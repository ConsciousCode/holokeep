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
//! A factor `@name` is a collection: what's in the folder
//! `collections/<name>` of the root anchor, an ordinary folder, linked
//! there by name as anything is.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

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

/// The tag `hk add` gives a file for the extension of the name it's
/// added by: `ext:` and the extension, lowercased, as `ext:.png`.
///
/// None if the name has none: no `.` but at its start, or letters and
/// digits not all that's after the last.
pub fn extension(name: &std::ffi::OsStr) -> Option<String> {
    let name = name.to_str()?;
    let dot = name.rfind('.').filter(|&dot| dot > 0)?;
    let extension = name.get(dot..)?;
    let letters = extension.get(1..)?;
    (!letters.is_empty() && letters.bytes().all(|byte| byte.is_ascii_alphanumeric())).then(|| format!("ext:{}", extension.to_ascii_lowercase()))
}

/// Whether a name under `tags/` is there: a tag some block has, a tag's
/// CID, or a query, whether or not anything matches it.
pub fn is_there(catalog: &Catalog, name: &str) -> Result<bool> {
    Ok(tagged(catalog, name)?.is_some() || parse(name).is_some())
}

/// What a whole name says as a tag, if it's one: one by that name that
/// some block has, else a tag by its CID.
fn tagged(catalog: &Catalog, name: &str) -> Result<Option<Vec<Link>>> {
    let Some(claims) = catalog.claims() else {
        return Ok(None);
    };
    if let Some(tag) = crate::claim::tag(name) {
        let has = claims.tagged(tag.multihash())?;
        if !has.is_empty() {
            return Ok(Some(dedup(has)));
        }
    }
    match name.parse::<Link>() {
        Ok(tag) => Ok(Some(dedup(claims.tagged(tag.multihash())?))),
        Err(_) => Ok(None),
    }
}

/// What has a tag named in a query, as a whole name says it, or what's
/// in a collection, for `@name`.
fn tag(catalog: &Catalog, name: &str) -> Result<Vec<Link>> {
    if let Some(tag) = tagged(catalog, name)? {
        return Ok(tag);
    }
    name.strip_prefix('@').map_or_else(|| Ok(Vec::new()), |collection| self::collection(catalog, collection))
}

/// The folder of the root anchor that collections are in.
pub const COLLECTIONS: &str = "collections";

/// What a collection holds: what's right in `collections/<name>`, as it
/// was last committed, an anchor by what it is now; nothing, if there's
/// no such folder.
pub fn collection(catalog: &Catalog, name: &str) -> Result<Vec<Link>> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Ok(Vec::new());
    }
    let Some(dir) = folder(catalog, &Path::new(COLLECTIONS).join(name))? else {
        return Ok(Vec::new());
    };
    let mut held = Vec::new();
    for entry in crate::export::list(catalog, &dir).unwrap_or_default() {
        match crate::fs::mount_point(catalog, &entry.cid)? {
            Some(anchor) => held.extend(catalog.anchor_value(&anchor)?),
            None => held.push(entry.cid),
        }
    }
    Ok(dedup(held))
}

/// The collections that hold a block, by name.
pub fn collections_of(catalog: &Catalog, block: &Link) -> Result<Vec<String>> {
    let Some(dir) = folder(catalog, Path::new(COLLECTIONS))? else {
        return Ok(Vec::new());
    };
    let mut holding = Vec::new();
    for entry in crate::export::list(catalog, &dir).unwrap_or_default() {
        let name = String::from_utf8_lossy(&entry.name).into_owned();
        if collection(catalog, &name)?.iter().any(|held| held.multihash() == block.multihash()) {
            holding.push(name);
        }
    }
    Ok(holding)
}

/// What's at a path of the soup, through a mount point there to what its
/// anchor is: none if nothing is.
fn folder(catalog: &Catalog, path: &Path) -> Result<Option<Link>> {
    let at = match crate::fs::find(catalog, path) {
        Ok(found) => found.at,
        Err(crate::store::Error::User(_)) => None,
        Err(e) => return Err(e),
    };
    let Some(at) = at else {
        return Ok(None);
    };
    crate::fs::mount_point(catalog, &at)?.map_or_else(|| Ok(Some(at)), |anchor| catalog.anchor_value(&anchor))
}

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

/// Each block, named as directories most often name it (the least such
/// name, if as often), or by its CID if none does or that name can't be
/// a file's.
///
/// Blocks that would share a name each have `~` and the end of
/// their CID put before its extension: `photo~abcdefgh.jpg`.
pub fn named(catalog: &Catalog, blocks: &[Link]) -> Result<Vec<(Vec<u8>, Link)>> {
    let mut chosen: Vec<(Vec<u8>, &Link)> = Vec::with_capacity(blocks.len());
    for block in blocks {
        let names = catalog.link_names(block.multihash())?;
        let best = names.into_iter().filter(|(name, _)| fits(name)).max_by(|(a, many_a), (b, many_b)| many_a.cmp(many_b).then_with(|| b.cmp(a)));
        chosen.push((best.map_or_else(|| block.to_string().into_bytes(), |(name, _)| name), block));
    }
    let mut sharing: HashMap<Vec<u8>, usize> = HashMap::new();
    for (name, _) in &chosen {
        let count = sharing.entry(name.clone()).or_default();
        *count = count.saturating_add(1);
    }
    Ok(chosen
        .into_iter()
        .map(|(name, block)| {
            let name = if sharing.get(&name).is_some_and(|&count| count > 1) { told_apart(&name, block) } else { name };
            (name, block.clone())
        })
        .collect())
}

/// Whether a name can be a file's in a directory.
fn fits(name: &[u8]) -> bool {
    !name.is_empty() && name != b"." && name != b".." && !name.contains(&b'/') && !name.contains(&0)
}

/// A name shared with others, told apart by the end of the block's CID,
/// put before its extension, if it has one.
fn told_apart(name: &[u8], block: &Link) -> Vec<u8> {
    let cid = block.to_string();
    let end = cid.get(cid.len().saturating_sub(8)..).unwrap_or(&cid);
    // An extension is after the last `.`, if that's not at the start
    let dot = name.iter().rposition(|&byte| byte == b'.').filter(|&dot| dot > 0);
    let (stem, extension) = dot.map_or((name, &b""[..]), |dot| name.split_at(dot));
    [stem, b"~", end.as_bytes(), extension].concat()
}

/// Which of these blocks a name says: one by its CID, or as `named`
/// names it.
pub fn entry(catalog: &Catalog, blocks: &[Link], name: &[u8]) -> Result<Option<Link>> {
    if let Some(cid) = std::str::from_utf8(name).ok().and_then(|name| name.parse::<Link>().ok())
        && let Some(block) = blocks.iter().find(|block| block.multihash() == cid.multihash())
    {
        return Ok(Some(block.clone()));
    }
    Ok(named(catalog, blocks)?.into_iter().find(|(named, _)| named == name).map(|(_, block)| block))
}

#[cfg(test)]
mod tests;
