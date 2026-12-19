//! Finding what's in the soup now by words: in its path, in what's said
//! of it (`attrs`), and in its tags.
//!
//! It looks through everything there is now, from the root anchor down,
//! then through what's mounted nowhere: anchors, and what's kept loose,
//! which `anchors/` and `cid/` have. So what's been forgotten is found
//! like anything else.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::rc::Rc;

use rusqlite::OptionalExtension as _;

use super::{Catalog, Id, Result, decode_key, names};
use crate::cid::{Cid as _, CidRef as _};
use crate::model::Link;
use crate::unixfs::DataType;

/// Something found: where it is, and what it is, or the anchor, at a mount
/// point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub is: Link,
    /// Whether a note, or anything else said of it, has one of the words.
    pub noted: bool,
}

/// A word, and what's said to have it, by a note or such, and by a tag.
struct Word {
    text: String,
    noted: HashSet<Id>,
    tagged: HashSet<Id>,
}

/// A directory to look in: where it is, and the anchors it's within, which
/// may be mounted in each other.
struct Ahead {
    node: Id,
    path: Vec<u8>,
    within: Rc<Vec<Id>>,
}

/// What a link in a directory is to.
enum To {
    Directory,
    /// A mount point, and what its anchor is.
    Anchor(Link, Id, Option<Id>),
    Other,
}

struct Search<'a> {
    catalog: &'a Catalog,
    words: Vec<Word>,
    /// What's been looked in, so what's mounted nowhere else is known.
    seen: HashSet<Id>,
    found: Vec<Found>,
}

impl Search<'_> {
    /// Whether every word is in a path or said of what's there, and one is
    /// of it alone: in its own name, or said of it. A folder's name says
    /// where everything in it is, not what each thing is.
    /// Says whether a note has one, if so.
    fn matches(&self, path: &[u8], name: &[u8], ids: &[Id]) -> Option<bool> {
        let lower = |bytes: &[u8]| String::from_utf8_lossy(bytes).to_lowercase();
        let (path, name) = (lower(path), lower(name));
        let noted = |word: &Word| ids.iter().any(|id| word.noted.contains(id));
        let said = |word: &Word| noted(word) || ids.iter().any(|id| word.tagged.contains(id));
        let all = self.words.iter().all(|word| path.contains(&word.text) || said(word)) && self.words.iter().any(|word| name.contains(&word.text) || said(word));
        all.then(|| self.words.iter().any(noted))
    }

    fn to(&self, target: Id) -> Result<To> {
        let node: Option<(i64, Option<Vec<u8>>)> = self.catalog.db.conn()
            .prepare_cached("SELECT type, data FROM unixfs_nodes WHERE block = ?1")?
            .query_row([target], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((kind, data)) = node else {
            return Ok(To::Other);
        };
        match u64::try_from(kind).ok().and_then(|kind| DataType::try_from(kind).ok()) {
            Some(DataType::Directory | DataType::HAMTShard) => Ok(To::Directory),
            Some(DataType::Symlink) => {
                let anchor = data.and_then(|data| String::from_utf8(data).ok())
                    .and_then(|data| data.strip_prefix("/anchors/")?.parse::<Link>().ok())
                    .filter(crate::claim::is_anchor);
                let Some(anchor) = anchor else {
                    return Ok(To::Other);
                };
                let Some(id) = self.catalog.db.lookup(anchor.multihash())? else {
                    return Ok(To::Other);
                };
                let value = self.catalog.anchor_value(&anchor)?.map(|value| self.catalog.db.lookup(value.multihash())).transpose()?.flatten();
                Ok(To::Anchor(anchor, id, value))
            },
            _ => Ok(To::Other),
        }
    }

    /// Look through a directory and all that's under it.
    fn under(&mut self, top: Id, path: Vec<u8>, within: Vec<Id>) -> Result<()> {
        self.seen.extend(std::iter::once(top).chain(within.iter().copied()));
        let mut ahead = vec![Ahead { node: top, path, within: Rc::new(within) }];
        while let Some(Ahead { node, path, within }) = ahead.pop() {
            let links: Vec<(Vec<u8>, Id, Vec<u8>)> = self.catalog.db.conn()
                .prepare_cached("SELECT name, target, prefix FROM unixfs_links WHERE node = ?1 ORDER BY idx DESC")?
                .query_map([node], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (name, target, prefix) in links {
                // A shard of the same directory
                if name.is_empty() {
                    ahead.push(Ahead { node: target, path: path.clone(), within: Rc::clone(&within) });
                    continue;
                }
                let at = if path.is_empty() { name.clone() } else { [path.as_slice(), b"/", &name].concat() };
                let to = self.to(target)?;
                let (ids, anchor) = match &to {
                    To::Anchor(anchor, id, value) => ([Some(*id), *value].into_iter().flatten().collect(), Some(anchor.clone())),
                    _ => (vec![target], None),
                };
                if let Some(noted) = self.matches(&at, &name, &ids) {
                    let is = match anchor {
                        Some(anchor) => Some(anchor),
                        None => self.cid(&prefix, target)?,
                    };
                    self.found.extend(is.map(|is| Found { path: PathBuf::from(OsStr::from_bytes(&at)), is, noted }));
                }
                self.seen.insert(target);
                match to {
                    To::Directory => ahead.push(Ahead { node: target, path: at, within: Rc::clone(&within) }),
                    To::Anchor(_, id, value) if !within.contains(&id) => {
                        self.seen.insert(id);
                        if let Some(value) = value {
                            self.seen.insert(value);
                            ahead.push(Ahead { node: value, path: at, within: Rc::new(within.iter().copied().chain([id]).collect()) });
                        }
                    },
                    _ => {},
                }
            }
        }
        Ok(())
    }

    fn cid(&self, prefix: &[u8], id: Id) -> Result<Option<Link>> {
        let multihash: Vec<u8> = self.catalog.db.conn().prepare_cached("SELECT multihash FROM multihashes WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
        Ok(Link::decode(&[prefix, multihash.as_slice()].concat()).ok())
    }

    /// Look at something mounted nowhere, and under it.
    fn loose(&mut self, is: &Link, value: &Link, path: String) -> Result<()> {
        let (Some(id), Some(top)) = (self.catalog.db.lookup(is.multihash())?, self.catalog.db.lookup(value.multihash())?) else {
            return Ok(());
        };
        if self.seen.contains(&id) {
            return Ok(());
        }
        let path = path.into_bytes();
        // Its CID isn't a name anyone gave it
        if let Some(noted) = self.matches(b"", b"", &[id, top]) {
            self.found.push(Found { path: PathBuf::from(OsStr::from_bytes(&path)), is: is.clone(), noted });
        }
        self.under(top, path, if is == value { Vec::new() } else { vec![id] })
    }
}

impl Catalog {
    /// What's in the soup now that every one of these words is of, whatever
    /// their case: in its path, in what's said of it, or in a tag it has;
    /// and one at least in its own name, or said of it. What a note says
    /// so of is first, as someone chose to; then by path, what's mounted
    /// first.
    pub fn find_words(&self, words: &[String]) -> Result<Vec<Found>> {
        let Some(claims) = &self.claims else {
            return Ok(Vec::new());
        };
        let words: Vec<String> = words.iter().map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let texts = claims.texts()?;
        let mut sought = Vec::new();
        for text in words {
            let (tagged, mut noted) = (claims.tagged_by(|tag| tag.to_lowercase().contains(&text))?, HashSet::new());
            for (id, _) in texts.iter().filter(|(_, note)| note.to_lowercase().contains(&text)) {
                // Said of it still, not only once
                let key: Vec<u8> = self.db.conn().prepare_cached("SELECT multihash FROM multihashes WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
                let now = self.attrs_of(decode_key("find", &key)?.as_ref())?;
                if now.iter().filter(|(name, _)| !name.starts_with(crate::claim::Attr::WORKED_OUT)).flat_map(|(_, heads)| heads)
                    .any(|(_, attr)| attr.value().is_some_and(|value| value.to_string().to_lowercase().contains(&text)))
                {
                    noted.extend(self.alike(*id)?);
                }
            }
            sought.push(Word { text, noted, tagged });
        }
        let mut search = Search { catalog: self, words: sought, seen: HashSet::new(), found: Vec::new() };
        if let Some(root) = self.root_anchor()?
            && let Some(value) = self.anchor_value(&root)?
            && let (Some(id), Some(top)) = (self.db.lookup(root.multihash())?, self.db.lookup(value.multihash())?)
        {
            search.under(top, Vec::new(), vec![id])?;
        }
        search.found.sort_by(|a, b| a.path.cmp(&b.path));
        let mounted = search.found.len();
        for (anchor, value) in claims.anchors()? {
            search.loose(&anchor, &value, format!("anchors/{anchor}"))?;
        }
        let mut tops = Vec::new();
        for top in claims.keeps()?.into_iter().filter(|top| !crate::claim::is_anchor(top)) {
            if self.db.lookup(top.multihash())?.is_some_and(|id| !search.seen.contains(&id)) {
                tops.push(top);
            }
        }
        // What's kept that's had a name is an older version of what has it
        let named = self.names_of(tops.iter().map(|top| top.multihash()))?;
        for (top, _) in tops.iter().zip(named).filter(|(_, names)| names::may_be_now(names)) {
            search.loose(top, top, format!("cid/{top}"))?;
        }
        if let Some(loose) = search.found.get_mut(mounted..) {
            loose.sort_by(|a, b| a.path.cmp(&b.path));
        }
        search.found.sort_by_key(|found| !found.noted);
        Ok(search.found)
    }
}
