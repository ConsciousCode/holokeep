//! What's under `tags/`: a tag's blocks, or a query's, named by what
//! they're named in the directories that link them.
//!
//! A name under `tags/` is a tag, by its name or its CID; or, if it's
//! neither and has `,` or `+` in it or `-` before it, a query: terms
//! joined by `+` (or), each of factors joined by `,` (and), any factor
//! but the first of a term may have `-` before it (not). So `a,b+c,-d` is
//! what has both `a` and `b`, with what has `c` but not `d`. A whole name
//! that's a tag is that tag, whatever's in it.
//!
//! A factor `@name` is a collection: what's in a folder `<name>` of
//! what's tagged `collections`, an anchor as it is now. That's
//! ordinarily one anchor mounted at `collections/` in the root, but it
//! needn't be there, or only one: a friend's, shared, adds theirs.

pub mod reading;
pub mod sniff;

use std::collections::{BTreeMap, HashMap};

use crate::cid::CidRef as _;
use crate::model::Link;
use crate::store::{Catalog, RefIndex as _, Result};

/// The blocks a name under `tags/` says, by multihash: none if it's
/// neither a tag nor a query, or no block has it.
pub fn members(catalog: &Catalog, name: &str) -> Result<Vec<Link>> {
    if let Some(tag) = tagged(catalog, name)? {
        return Ok(tag);
    }
    let Some(terms) = parse(name) else {
        return Ok(Vec::new());
    };
    let mut found: BTreeMap<Vec<u8>, Link> = BTreeMap::new();
    for factors in terms {
        let mut term: Option<BTreeMap<Vec<u8>, Link>> = None;
        for (not, factor) in factors {
            let has = by_multihash(tag(catalog, factor)?);
            term = Some(match (term, not) {
                (None, _) => has,
                (Some(mut term), false) => {
                    term.retain(|key, _| has.contains_key(key));
                    term
                },
                (Some(mut term), true) => {
                    term.retain(|key, _| !has.contains_key(key));
                    term
                },
            });
        }
        found.extend(term.unwrap_or_default());
    }
    Ok(found.into_values().collect())
}

/// The tags `hk add` gives a file for the extension of the name it's
/// added by: `ext:` and the extension, lowercased, as `ext:.png`.
///
/// If that's one that wraps another, as a compressor's or a backup's
/// does, the two together too, as `ext:.tar.gz` with `ext:.gz`.
///
/// A version's numbers aren't an extension: they're passed over for the
/// one before them, so `libogg.so.0.8.5` gets `ext:.so`.
///
/// None if the name has no extension: no `.` but at its start, or letters
/// and digits not all that's after the last, or only numbers.
pub fn extensions(name: &std::ffi::OsStr) -> Vec<String> {
    let Some(name) = name.to_str() else {
        return Vec::new();
    };
    let mut found = extension_of(name);
    while let Some((stem, last)) = found
        && last.bytes().all(|byte| byte.is_ascii_digit())
    {
        found = extension_of(stem);
    }
    let Some((stem, last)) = found else {
        return Vec::new();
    };
    let last = last.to_ascii_lowercase();
    let mut tags = vec![format!("ext:.{last}")];
    if WRAPPERS.contains(&last.as_str())
        && let Some((_, inner)) = extension_of(stem)
    {
        tags.push(format!("ext:.{}.{last}", inner.to_ascii_lowercase()));
    }
    tags
}

/// Extensions of what wraps a file of another: compressors' and backups'.
const WRAPPERS: &[&str] = &["gz", "bz2", "xz", "zst", "lz4", "lz", "lzma", "z", "bak", "orig", "old"];

/// A name's stem and its extension, without the `.`: none if there's no
/// `.` but at its start, or what's after the last isn't all letters and
/// digits.
fn extension_of(name: &str) -> Option<(&str, &str)> {
    let dot = name.rfind('.').filter(|&dot| dot > 0)?;
    let (stem, extension) = (name.get(..dot)?, name.get(dot.checked_add(1)?..)?);
    (!extension.is_empty() && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())).then_some((stem, extension))
}

/// A tag's name as a name under `tags/`, as a URL writes it.
///
/// `%`, `/` and NUL, which no file's name can have or which would read as
/// one of these, are written as `%` and their byte in hex
/// (`mime:text%2Fplain`), so every tag is there by a name of its own. None
/// for one that's no name at all (empty, `.` or `..`), which is there by
/// its CID.
pub fn shown(tag: &str) -> Option<String> {
    if tag.is_empty() || tag == "." || tag == ".." {
        return None;
    }
    let mut shown = String::with_capacity(tag.len());
    for c in tag.chars() {
        match c {
            '%' => shown.push_str("%25"),
            '/' => shown.push_str("%2F"),
            '\0' => shown.push_str("%00"),
            c => shown.push(c),
        }
    }
    Some(shown)
}

/// What a name under `tags/` says: each `%` and two hex digits the byte
/// they stand for, as [`shown`] writes them, or any other. None if a `%`
/// isn't followed by two, or what's said isn't UTF-8.
pub fn unshown(name: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(name.len());
    let mut rest = name.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = std::str::from_utf8(rest.get(..2)?).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
        rest = rest.get(2..)?;
    }
    String::from_utf8(bytes).ok()
}

/// Whether a name under `tags/` is there: a tag some block has, a tag's
/// CID, or a query, whether or not anything matches it.
pub fn is_there(catalog: &Catalog, name: &str) -> Result<bool> {
    Ok(tagged(catalog, name)?.is_some() || parse(name).is_some())
}

/// What a whole name says as a tag, if it's one: one by that name that
/// some block has, else a tag by its CID.
fn tagged(catalog: &Catalog, name: &str) -> Result<Option<Vec<Link>>> {
    Ok(whole_tag(catalog, name)?.map(|(_, has)| has))
}

/// The tag a whole name is, if it's one, as `tagged` finds it, with what
/// has it: none for a query, which is no one tag.
pub fn whole_tag(catalog: &Catalog, name: &str) -> Result<Option<(Link, Vec<Link>)>> {
    let Some(claims) = catalog.claims() else {
        return Ok(None);
    };
    if let Some(tag) = crate::claim::tag(name) {
        let has = claims.tagged(tag.multihash())?;
        if !has.is_empty() {
            return Ok(Some((tag, dedup(has))));
        }
    }
    match name.parse::<Link>() {
        Ok(tag) => {
            let has = dedup(claims.tagged(tag.multihash())?);
            Ok(Some((tag, has)))
        },
        Err(_) => Ok(None),
    }
}

/// What has a tag named in a query, as a whole name says it, or what's
/// in a collection, for `@name`.
fn tag(catalog: &Catalog, name: &str) -> Result<Vec<Link>> {
    if let Some(tag) = tagged(catalog, name)? {
        return Ok(tag);
    }
    name.strip_prefix('@').map_or_else(|| Ok(Vec::new()), |collection| Ok(dedup(self::collection(catalog, collection)?.into_iter().map(|(_, block)| block).collect())))
}

/// The tag that says what holds collections: an anchor tagged so holds,
/// as it is now, a collection in each of its folders; any other block
/// tagged so, as it is.
pub const COLLECTIONS: &str = "collections";

/// What holds collections: what's tagged `collections`, each anchor by
/// what it is now.
fn shelves(catalog: &Catalog) -> Result<Vec<Link>> {
    let (Some(claims), Some(tag)) = (catalog.claims(), crate::claim::tag(COLLECTIONS)) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for block in dedup(claims.tagged(tag.multihash())?) {
        if crate::claim::is_anchor(&block) {
            found.extend(catalog.anchor_value(&block)?);
        } else {
            found.push(block);
        }
    }
    Ok(found)
}

/// What a block is as a folder: through a mount point, what its anchor
/// is now.
fn through(catalog: &Catalog, block: Link) -> Result<Option<Link>> {
    crate::fs::mount_point(catalog, &block)?.map_or_else(|| Ok(Some(block)), |anchor| catalog.anchor_value(&anchor))
}

/// What a collection holds, each by its name there: what's right in each
/// folder of that name of what holds collections, an anchor by what it
/// is now.
pub fn collection(catalog: &Catalog, name: &str) -> Result<Vec<(Vec<u8>, Link)>> {
    let mut held = Vec::new();
    for shelf in shelves(catalog)? {
        for folder in crate::export::list(catalog, &shelf).unwrap_or_default() {
            if folder.name != name.as_bytes() {
                continue;
            }
            let Some(folder) = through(catalog, folder.cid)? else {
                continue;
            };
            for entry in crate::export::list(catalog, &folder).unwrap_or_default() {
                held.extend(through(catalog, entry.cid)?.map(|block| (entry.name, block)));
            }
        }
    }
    Ok(held)
}

/// The collections that hold a block, by name.
pub fn collections_of(catalog: &Catalog, block: &Link) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for shelf in shelves(catalog)? {
        names.extend(crate::export::list(catalog, &shelf).unwrap_or_default().into_iter().map(|folder| String::from_utf8_lossy(&folder.name).into_owned()));
    }
    names.sort();
    names.dedup();
    let mut holding = Vec::new();
    for name in names {
        if collection(catalog, &name)?.iter().any(|(_, held)| held.multihash() == block.multihash()) {
            holding.push(name);
        }
    }
    Ok(holding)
}

/// Names a query's collections give what they hold, by multihash: what
/// each is named in the first collection it's in, of those not negated.
/// None for a whole name that's a tag.
pub fn hints(catalog: &Catalog, name: &str) -> Result<Hints> {
    let mut hints = Hints::new();
    if tagged(catalog, name)?.is_some() {
        return Ok(hints);
    }
    for (not, factor) in parse(name).unwrap_or_default().into_iter().flatten() {
        if not || tagged(catalog, factor)?.is_some() {
            continue;
        }
        let Some(collection) = factor.strip_prefix('@') else {
            continue;
        };
        for (named, block) in self::collection(catalog, collection)? {
            hints.entry(block.multihash().to_bytes()).or_insert(named);
        }
    }
    Ok(hints)
}

/// Names to call blocks by, rather than as directories most often name
/// them, by multihash.
pub type Hints = HashMap<Vec<u8>, Vec<u8>>;

/// A query's terms, each its factors, with whether each is negated: none
/// if it's no query, or a factor's empty, or a term's first is negated.
fn parse(name: &str) -> Option<Vec<Vec<(bool, &str)>>> {
    if !name.contains([',', '+']) && !name.starts_with(['-', '@']) {
        return None;
    }
    name.split('+')
        .map(|term| {
            term.split(',')
                .enumerate()
                .map(|(i, factor)| {
                    let (not, factor) = factor.strip_prefix('-').map_or((false, factor), |factor| (true, factor));
                    (!(factor.is_empty() || not && i == 0)).then_some((not, factor))
                })
                .collect()
        })
        .collect()
}

/// Blocks by multihash, the first CID each is said by.
fn by_multihash(links: Vec<Link>) -> BTreeMap<Vec<u8>, Link> {
    let mut found = BTreeMap::new();
    for link in links {
        found.entry(link.multihash().to_bytes()).or_insert(link);
    }
    found
}

fn dedup(links: Vec<Link>) -> Vec<Link> {
    by_multihash(links).into_values().collect()
}

/// Each block, named as `hints` name it, else as directories most often
/// name it (the least such name, if as often), else by its CID, if none
/// does or that name can't be a file's.
///
/// Of blocks that would share a name, the one this node knew of first
/// keeps it, so a block that comes later doesn't rename one already
/// listed; the rest each have `~` and the start of their hash put before
/// its extension: `photo~abcdefgh.jpg`, which finds it wherever it's
/// listed, as `alias` does.
pub fn named(catalog: &Catalog, blocks: &[Link], hints: &Hints) -> Result<Vec<(Vec<u8>, Link)>> {
    let mut chosen: Vec<(Vec<u8>, &Link)> = Vec::with_capacity(blocks.len());
    for block in blocks {
        let hint = hints.get(&block.multihash().to_bytes()).filter(|name| fits(name)).cloned();
        let name = match hint {
            Some(name) => Some(name),
            None => catalog.link_names(block.multihash())?.into_iter().filter(|(name, _)| fits(name)).max_by(|(a, many_a), (b, many_b)| many_a.cmp(many_b).then_with(|| b.cmp(a))).map(|(name, _)| name),
        };
        chosen.push((name.unwrap_or_else(|| block.to_string().into_bytes()), block));
    }
    let mut sharing: HashMap<Vec<u8>, Vec<&Link>> = HashMap::new();
    for (name, block) in &chosen {
        sharing.entry(name.clone()).or_default().push(block);
    }
    let mut keeps: HashMap<Vec<u8>, &Link> = HashMap::new();
    for (name, alike) in sharing {
        keeps.extend(first(catalog, alike)?.map(|block| (name, block)));
    }
    Ok(chosen
        .into_iter()
        .map(|(name, block)| {
            let name = if keeps.get(&name).is_some_and(|keeper| keeper.multihash() == block.multihash()) { name } else { told_apart(&name, block) };
            (name, block.clone())
        })
        .collect())
}

/// Which of blocks that would share a name keeps it: the one this node
/// knew of first, else, if it knows of none, the least by multihash.
fn first<'a>(catalog: &Catalog, blocks: Vec<&'a Link>) -> Result<Option<&'a Link>> {
    let mut first = None;
    for block in blocks {
        let known = match catalog.claims() {
            Some(claims) => claims.known_since(block.multihash())?,
            None => None,
        };
        let order = (known.is_none(), known.unwrap_or_default(), block.multihash().to_bytes());
        if first.as_ref().is_none_or(|(least, _)| order < *least) {
            first = Some((order, block));
        }
    }
    Ok(first.map(|(_, block)| block))
}

/// Whether a name can be a file's in a directory.
fn fits(name: &[u8]) -> bool {
    !name.is_empty() && name != b"." && name != b".." && !name.contains(&b'/') && !name.contains(&0)
}

/// What tells a block apart from others of its name: the start of its
/// hash, in lowercase base32 as CIDs are, 8 letters and digits.
fn mark(block: &Link) -> String {
    marked(block.digest_ref())
}

/// A mark of a digest: the start of it, 8 characters of base32.
pub(crate) fn marked(digest: &[u8]) -> String {
    let mut mark = multibase::Base::Base32Lower.encode(digest.get(..5).unwrap_or(digest));
    mark.truncate(8);
    mark
}

/// A name shared with others, told apart by `mark`, put before its
/// extension, if it has one.
fn told_apart(name: &[u8], block: &Link) -> Vec<u8> {
    let (stem, extension) = split(name);
    [stem, b"~", mark(block).as_bytes(), extension].concat()
}

/// A name's stem and its extension, from its last `.`, if that's not at
/// its start.
fn split(name: &[u8]) -> (&[u8], &[u8]) {
    let dot = name.iter().rposition(|&byte| byte == b'.').filter(|&dot| dot > 0);
    dot.map_or((name, &b""[..]), |dot| name.split_at(dot))
}

/// Which of these blocks a name says: one as `named` names it, or as
/// `alias` finds it.
pub fn entry(catalog: &Catalog, blocks: &[Link], hints: &Hints, name: &[u8]) -> Result<Option<Link>> {
    if let Some((_, block)) = named(catalog, blocks, hints)?.into_iter().find(|(named, _)| named == name) {
        return Ok(Some(block));
    }
    alias(catalog, blocks, name)
}

/// Which of these blocks a name says, listed by it or not.
///
/// One by its CID; or with `~` and its `mark` at the end of the name's
/// stem, as `photo~abcdefgh.jpg`, whatever the rest; or by any name a
/// directory links it by, the one this node knew of first if several are.
pub fn alias(catalog: &Catalog, blocks: &[Link], name: &[u8]) -> Result<Option<Link>> {
    if let Some(cid) = std::str::from_utf8(name).ok().and_then(|name| name.parse::<Link>().ok())
        && let Some(block) = blocks.iter().find(|block| block.multihash() == cid.multihash())
    {
        return Ok(Some(block.clone()));
    }
    let (stem, _) = split(name);
    if let Some(block) = blocks.iter().find(|block| stem.strip_suffix(mark(block).as_bytes()).is_some_and(|rest| rest.ends_with(b"~"))) {
        return Ok(Some(block.clone()));
    }
    let mut linked = Vec::new();
    for block in blocks {
        if catalog.link_names(block.multihash())?.iter().any(|(named, _)| named == name) {
            linked.push(block);
        }
    }
    Ok(first(catalog, linked)?.cloned())
}

#[cfg(test)]
mod tests;
