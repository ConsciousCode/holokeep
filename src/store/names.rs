//! Where blocks are in the soup, from the bottom up: the paths of the
//! files and directories they're of.
//!
//! What links to a block is every version there's been of what it's in,
//! and a directory high up has had as many as there've been changes under
//! it. So the climb goes only to the nearest anchor, where every version
//! of a directory comes to one name; then on from the anchor itself, from
//! whatever mounts it, to the next; and so to the root. Whether a path
//! found so is there now is asked of the soup, from the top down, as its
//! anchors are now.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::{Catalog, Id, Key, Result};
use crate::cid::{Cid as _, CidRef as _};
use crate::model::Link;

/// The most links climbed to an anchor: deeper than any directory is.
const DEEPEST: usize = 1024;

/// How a name a block was found by stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// The block's of what's there.
    Now,
    /// The block's of an older version of what's there.
    Older,
    /// Nothing's there any more.
    Gone,
}

/// Names under anchors: each anchor, and the path from it.
type Under = BTreeSet<(Id, Vec<u8>)>;

struct Climb<'a> {
    catalog: &'a Catalog,
    root: Option<Id>,
    /// What's been found of each node, as many are under the same.
    under: HashMap<Id, Rc<Under>>,
    anchors: HashMap<Id, Rc<BTreeSet<Vec<u8>>>>,
    /// The anchors being climbed from, which may be mounted in each other.
    within: HashSet<Id>,
    /// What's at a path now, by its multihash.
    now: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

/// A path with a name after it, either of which may be nothing.
fn joined(path: &[u8], name: &[u8]) -> Vec<u8> {
    let between: &[u8] = if path.is_empty() || name.is_empty() { b"" } else { b"/" };
    [path, between, name].concat()
}

impl Climb<'_> {
    /// What links to a node, and by what name.
    fn links_to(&self, node: Id) -> Result<Vec<(Id, Vec<u8>)>> {
        Ok(self.catalog.db.conn()
            .prepare_cached("SELECT DISTINCT node, name FROM unixfs_links WHERE target = ?1")?
            .query_map([node], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The anchors a node's been the value of.
    fn set_on(&self, node: Id) -> Result<Vec<Id>> {
        Ok(self.catalog.db.conn()
            .prepare_cached("SELECT DISTINCT t.target FROM set_claims s JOIN claim_targets t ON t.claim = s.id WHERE s.value = ?1")?
            .query_map([node], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The files and directories a block's of: itself, if it has a name or
    /// an anchor, or those it's a piece of.
    fn wholes(&self, block: Id) -> Result<BTreeSet<Id>> {
        let (mut wholes, mut seen, mut ahead) = (BTreeSet::new(), HashSet::from([block]), vec![block]);
        while let Some(node) = ahead.pop() {
            let links = self.links_to(node)?;
            if links.iter().any(|(_, name)| !name.is_empty()) || !self.set_on(node)?.is_empty() {
                wholes.insert(node);
            }
            ahead.extend(links.into_iter().filter(|(_, name)| name.is_empty()).map(|(node, _)| node).filter(|&node| seen.insert(node)));
        }
        Ok(wholes)
    }

    /// The names a node's had under the nearest anchors.
    fn under(&mut self, node: Id, depth: usize) -> Result<Rc<Under>> {
        if let Some(found) = self.under.get(&node) {
            return Ok(found.clone());
        }
        let mut found: Under = self.set_on(node)?.into_iter().map(|anchor| (anchor, Vec::new())).collect();
        if let Some(deeper) = depth.checked_sub(1) {
            for (parent, name) in self.links_to(node)? {
                found.extend(self.under(parent, deeper)?.iter().map(|(anchor, path)| (*anchor, joined(path, &name))));
            }
        }
        let found = Rc::new(found);
        self.under.insert(node, found.clone());
        Ok(found)
    }

    /// The paths an anchor's been mounted at, from the root; or where
    /// `anchors/` has it, if it's been at none.
    fn paths_of_anchor(&mut self, anchor: Id) -> Result<Rc<BTreeSet<Vec<u8>>>> {
        if let Some(found) = self.anchors.get(&anchor) {
            return Ok(found.clone());
        }
        let mut found = BTreeSet::new();
        if self.root == Some(anchor) {
            found.insert(Vec::new());
        }
        else if self.within.insert(anchor) {
            let cid = self.cid(anchor)?;
            let mounts: Vec<Id> = match &cid {
                Some(cid) => self.catalog.db.conn()
                    .prepare_cached("SELECT block FROM unixfs_nodes WHERE type = ?1 AND data = ?2")?
                    .query_map(rusqlite::params![i64::try_from(u64::from(crate::unixfs::DataType::Symlink)).unwrap_or_default(), format!("/anchors/{cid}").into_bytes()], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?,
                None => Vec::new(),
            };
            for mount in mounts {
                found.extend(self.paths(mount)?);
            }
            self.within.remove(&anchor);
            if found.is_empty() && let Some(cid) = cid {
                found.insert(format!("anchors/{cid}").into_bytes());
            }
            // Found from within another's climb, it may be short of those
            // through it
            if !self.within.is_empty() {
                return Ok(Rc::new(found));
            }
        }
        let found = Rc::new(found);
        self.anchors.insert(anchor, found.clone());
        Ok(found)
    }

    /// Every path a file or directory's been at, from the root.
    fn paths(&mut self, node: Id) -> Result<BTreeSet<Vec<u8>>> {
        let mut paths = BTreeSet::new();
        for (anchor, name) in self.under(node, DEEPEST)?.iter() {
            paths.extend(self.paths_of_anchor(*anchor)?.iter().map(|path| joined(path, name)));
        }
        Ok(paths)
    }

    fn multihash(&self, id: Id) -> Result<Vec<u8>> {
        Ok(self.catalog.db.conn().prepare_cached("SELECT multihash FROM multihashes WHERE id = ?1")?.query_row([id], |row| row.get(0))?)
    }

    /// An anchor's CID.
    fn cid(&self, id: Id) -> Result<Option<Link>> {
        // An anchor's its own CID, dag-cbor, and no block to have one on
        // record
        let bytes = [&[0x01, 0x71], self.multihash(id)?.as_slice()].concat();
        Ok(Link::decode(&bytes).ok().filter(crate::claim::is_anchor))
    }

    fn standing(&mut self, path: &[u8], whole: &[u8]) -> Standing {
        let catalog = self.catalog;
        let now = self.now.entry(path.to_vec()).or_insert_with(|| {
            crate::fs::find(catalog, Path::new(OsStr::from_bytes(path))).ok().and_then(|found| found.at).map(|cid| cid.multihash().to_bytes())
        });
        match now {
            Some(now) if now == whole => Standing::Now,
            Some(_) => Standing::Older,
            None => Standing::Gone,
        }
    }
}

impl Catalog {
    /// Where each of these blocks is in the soup: the paths, from its top,
    /// of the files and directories it's of. Where it's there now, if it
    /// is; else where an older version of what's there had it; else where
    /// something that's gone did. Under `anchors/` only where nothing has
    /// mounted the anchor. None for one that nothing in the soup has had.
    pub fn names_of<'a>(&self, blocks: impl IntoIterator<Item = Key<'a>>) -> Result<Vec<BTreeMap<PathBuf, Standing>>> {
        let root = self.root_anchor()?.map(|root| self.db.lookup(root.multihash())).transpose()?.flatten();
        let mut climb = Climb { catalog: self, root, under: HashMap::new(), anchors: HashMap::new(), within: HashSet::new(), now: HashMap::new() };
        blocks.into_iter()
            .map(|block| {
                let mut found: BTreeMap<PathBuf, Standing> = BTreeMap::new();
                let Some(block) = self.db.lookup(block)? else {
                    return Ok(found);
                };
                for whole in climb.wholes(block)? {
                    let key = climb.multihash(whole)?;
                    for path in climb.paths(whole)? {
                        let standing = climb.standing(&path, &key);
                        let at = found.entry(PathBuf::from(OsStr::from_bytes(&path))).or_insert(standing);
                        *at = standing.min(*at);
                    }
                }
                let best = found.values().min().copied();
                found.retain(|_, standing| Some(*standing) == best);
                // By its anchor alone only where that's mounted nowhere
                let mounted = |path: &PathBuf| !path.starts_with("anchors");
                if found.keys().any(mounted) {
                    found.retain(|path, _| mounted(path));
                }
                Ok(found)
            })
            .collect()
    }
}
