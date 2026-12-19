//! Where blocks are in the soup, from the bottom up: the paths of the
//! files and directories they're of.
//!
//! What links to a block is every version there's been of what it's in,
//! and a directory high up has had as many as there've been changes under
//! it. So the climb goes only to the nearest anchor, where every version
//! of a directory comes to one name; then on from the anchor itself, from
//! whatever mounts it, to the next; and so to the root. Whether a path
//! found so is there now is asked of the soup, from the top down, as its
//! anchors are now. What climbs to no anchor, to a directory that nothing
//! links to but a keep, is named from that, under `cid/`: what's in one
//! nothing keeps is on its way out, as history whose sets are gone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::{Catalog, Id, Key, RefIndex as _, Result};
use crate::cid::{Cid as _, CidRef as _};
use crate::model::Link;
use crate::multihash::Multihash;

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
    /// Under `cid/`: in a directory no anchor has had, which nothing links
    /// to but a keep, as what `hk add` makes is till it's put somewhere. It's always
    /// there, being named by its CID, but a name of any other standing is
    /// better.
    Loose,
}

/// Names under anchors: each anchor, and the path from it.
type Under = BTreeSet<(Id, Vec<u8>)>;

/// Every name something's had, and how each stands.
pub type Names = BTreeMap<PathBuf, Standing>;

/// Whether what has these names may be of what's there now: one of them
/// is, or is loose, or it has none, so nothing says it isn't.
#[must_use]
pub fn may_be_now(names: &Names) -> bool {
    names.is_empty() || names.values().any(|standing| matches!(standing, Standing::Now | Standing::Loose))
}

/// Those of its names that stand best, and under `anchors/` only where it
/// has no other.
fn best(mut found: Names) -> Names {
    let best = found.values().min().copied();
    found.retain(|_, standing| Some(*standing) == best);
    let mounted = |path: &PathBuf| !path.starts_with("anchors");
    if found.keys().any(mounted) {
        found.retain(|path, _| mounted(path));
    }
    found
}

/// What nothing keeps, as `Catalog::trash` finds it.
#[derive(Debug, Default)]
pub struct Trash {
    /// The tops of it, which nothing else in it links to, with their names.
    pub tops: Vec<(Link, Names)>,
    /// How many blocks there are in all, and their bytes.
    pub blocks: usize,
    pub bytes: u64,
}

struct Climb<'a> {
    catalog: &'a Catalog,
    root: Option<Id>,
    /// What's been found of each node, as many are under the same.
    under: HashMap<Id, Rc<Under>>,
    anchors: HashMap<Id, Rc<BTreeSet<Vec<u8>>>>,
    /// The anchors being climbed from, which may be mounted in each other.
    within: HashSet<Id>,
    /// What's at a path now, by multihash: at a mount point, the link and
    /// what its anchor is.
    now: HashMap<Vec<u8>, Option<Vec<Vec<u8>>>>,
}

/// A path with a name after it, either of which may be nothing.
fn joined(path: &[u8], name: &[u8]) -> Vec<u8> {
    let between: &[u8] = if path.is_empty() || name.is_empty() { b"" } else { b"/" };
    [path, between, name].concat()
}

impl Climb<'_> {
    /// What links to a node, and by what name: none, for a symlink that's a
    /// view of it, whose own name is where it is.
    fn links_to(&self, node: Id) -> Result<Vec<(Id, Vec<u8>)>> {
        Ok(self.catalog.db.conn()
            .prepare_cached(
                "SELECT node, name FROM unixfs_links WHERE target = ?1
                 UNION SELECT r.source, x'' FROM refs r JOIN unixfs_nodes n ON n.block = r.source
                     WHERE r.target = ?1 AND n.type = ?2 AND substr(n.data, 1, 5) = CAST('/cid/' AS BLOB)",
            )?
            .query_map(rusqlite::params![node, i64::try_from(u64::from(crate::unixfs::DataType::Symlink)).unwrap_or_default()], |row| Ok((row.get(0)?, row.get(1)?)))?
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
            let parents = self.links_to(node)?;
            // A top of its own, named from under `cid/`
            if parents.is_empty() && found.is_empty() {
                found.insert((node, Vec::new()));
            }
            for (parent, name) in parents {
                found.extend(self.under(parent, deeper)?.iter().map(|(anchor, path)| (*anchor, joined(path, &name))));
            }
        }
        let found = Rc::new(found);
        self.under.insert(node, found.clone());
        Ok(found)
    }

    /// The links that mount an anchor, in any version of anything.
    fn mounts_of(&self, anchor: &Link) -> Result<Vec<Id>> {
        Ok(self.catalog.db.conn()
            .prepare_cached("SELECT block FROM unixfs_nodes WHERE type = ?1 AND data = ?2")?
            .query_map(rusqlite::params![i64::try_from(u64::from(crate::unixfs::DataType::Symlink)).unwrap_or_default(), format!("/anchors/{anchor}").into_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The paths an anchor's been mounted at, from the root; or where
    /// `anchors/` has it, if it's been at none. For a top that's no anchor,
    /// where `cid/` has it, if it's kept.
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
            for mount in cid.as_ref().map(|cid| self.mounts_of(cid)).transpose()?.unwrap_or_default() {
                found.extend(self.paths(mount)?);
            }
            self.within.remove(&anchor);
            match cid {
                Some(cid) if found.is_empty() => {
                    found.insert(format!("anchors/{cid}").into_bytes());
                },
                Some(_) => {},
                None => {
                    let key = super::decode_key("names", &self.multihash(anchor)?)?;
                    if self.catalog.claims.as_ref().map(|claims| claims.kept(key.as_ref())).transpose()?.unwrap_or_default() {
                        found.extend(self.catalog.cid_of(key.as_ref())?.map(|top| format!("cid/{top}").into_bytes()));
                    }
                },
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

    /// Add the names a file or directory's had, and how each stands.
    fn name(&mut self, node: Id, found: &mut Names) -> Result<()> {
        let key = self.multihash(node)?;
        for path in self.paths(node)? {
            let standing = self.standing(&path, &key);
            let at = found.entry(PathBuf::from(OsStr::from_bytes(&path))).or_insert(standing);
            *at = standing.min(*at);
        }
        Ok(())
    }

    /// Every name a block's had, and how each stands, by the place in an
    /// anchor each is of.
    fn places(&mut self, block: Key<'_>) -> Result<Vec<Names>> {
        // By anchor and path in it: one place, whichever of the files a
        // block's of was there, as each version of a file is another
        let mut places: BTreeMap<(Id, Vec<u8>), Names> = BTreeMap::new();
        let Some(block) = self.catalog.db.lookup(block)? else {
            return Ok(Vec::new());
        };
        for whole in self.wholes(block)? {
            let key = self.multihash(whole)?;
            for (anchor, name) in self.under(whole, DEEPEST)?.iter() {
                for path in self.paths_of_anchor(*anchor)?.iter() {
                    let path = joined(path, name);
                    let standing = self.standing(&path, &key);
                    let found = places.entry((*anchor, name.clone())).or_default();
                    let at = found.entry(PathBuf::from(OsStr::from_bytes(&path))).or_insert(standing);
                    *at = standing.min(*at);
                }
            }
        }
        Ok(places.into_values().filter(|found| !found.is_empty()).collect())
    }

    /// Every name a block's had, and how each stands.
    fn everywhere(&mut self, block: Key<'_>) -> Result<Names> {
        let mut found = Names::new();
        let Some(block) = self.catalog.db.lookup(block)? else {
            return Ok(found);
        };
        for whole in self.wholes(block)? {
            self.name(whole, &mut found)?;
        }
        Ok(found)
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
        if path.starts_with(b"cid/") {
            return Standing::Loose;
        }
        let catalog = self.catalog;
        let now = self.now.entry(path.to_vec()).or_insert_with(|| {
            let at = crate::fs::find(catalog, Path::new(OsStr::from_bytes(path))).ok().and_then(|found| found.at)?;
            let value = crate::fs::mount_point(catalog, &at).ok().flatten().and_then(|anchor| catalog.anchor_value(&anchor).ok().flatten());
            let viewed = crate::fs::view_at(catalog, &at).ok().flatten().map(|(of, _)| of);
            Some([Some(at), value, viewed].into_iter().flatten().map(|cid| cid.multihash().to_bytes()).collect())
        });
        match now {
            Some(now) if now.iter().any(|now| now == whole) => Standing::Now,
            Some(_) => Standing::Older,
            None => Standing::Gone,
        }
    }
}

impl Catalog {
    fn climb(&self) -> Result<Climb<'_>> {
        let root = self.root_anchor()?.map(|root| self.db.lookup(root.multihash())).transpose()?.flatten();
        Ok(Climb { catalog: self, root, under: HashMap::new(), anchors: HashMap::new(), within: HashSet::new(), now: HashMap::new() })
    }

    /// Every anchor held but the root, with what it is now and where it's
    /// mounted: where it was, if it's mounted nowhere now; and nowhere, if it
    /// never was. One mounted only in an anchor that never was itself is
    /// named under `anchors/`; a machine's own, under `machines/`. `Older`
    /// says another anchor, or something else, has the name now.
    pub fn anchors_named(&self) -> Result<Vec<(Link, Link, Names)>> {
        let (Some(claims), root) = (&self.claims, self.root_anchor()?) else {
            return Ok(Vec::new());
        };
        let mut climb = self.climb()?;
        let machines = crate::machine::anchors(self)?;
        let mut named = Vec::new();
        for (anchor, value) in claims.anchors()? {
            if root.as_ref() == Some(&anchor) {
                continue;
            }
            let mut found = Names::new();
            for mount in climb.mounts_of(&anchor)? {
                climb.name(mount, &mut found)?;
            }
            // In the mount, though nothing in the soup says so
            found.extend(machines.iter().filter(|(_, machine)| *machine == anchor).map(|(name, _)| (Path::new("machines").join(name), Standing::Now)));
            named.push((anchor, value, best(found)));
        }
        Ok(named)
    }

    /// What this account put here, or had copied here, that nothing keeps,
    /// so what may be collected: by its tops, each with the names it's had,
    /// as `names_of` gives them. Claims are left out, as they're collected
    /// by rules of their own.
    pub fn trash(&self) -> Result<Trash> {
        let all = self.unplaced()?;
        let among: HashSet<Vec<u8>> = all.iter().map(Multihash::to_bytes).collect();
        let mut trash = Trash { blocks: all.len(), ..Trash::default() };
        let mut tops = Vec::new();
        for key in &all {
            trash.bytes = trash.bytes.saturating_add(self.held_size(key.as_ref())?.unwrap_or_default());
            if !self.backrefs(key.as_ref())?.iter().any(|from| among.contains(&from.to_bytes()))
                && let Some(cid) = self.cid_of(key.as_ref())?
            {
                tops.push(cid);
            }
        }
        let names = self.names_of(tops.iter().map(|cid| cid.multihash()))?;
        trash.tops = tops.into_iter().zip(names).collect();
        Ok(trash)
    }

    /// Where an anchor is in the soup now, from its top: the top itself for
    /// the root anchor. None if nothing there mounts it.
    pub fn anchor_place(&self, anchor: &Link) -> Result<Option<PathBuf>> {
        let Some(id) = self.db.lookup(anchor.multihash())? else {
            return Ok(None);
        };
        let paths = self.climb()?.paths_of_anchor(id)?;
        Ok(paths.iter()
            .filter(|path| !path.starts_with(b"anchors/"))
            .map(|path| PathBuf::from(OsStr::from_bytes(path)))
            // Where it was mounted once, something else may be now
            .find(|path| crate::fs::find(self, path).is_ok_and(|found| {
                (found.anchor.as_ref() == Some(anchor) && found.rel.as_os_str().is_empty())
                    || found.at.is_some_and(|at| crate::fs::mount_point(self, &at).ok().flatten().as_ref() == Some(anchor))
            })))
    }

    /// Where each of these blocks is in the soup: the paths, from its top,
    /// of the files and directories it's of. Where it's there now, if it
    /// is; else where an older version of what's there had it; else where
    /// something that's gone did. Under `anchors/` only where nothing has
    /// mounted the anchor. None for one that nothing in the soup has had.
    pub fn names_of<'a>(&self, blocks: impl IntoIterator<Item = Key<'a>>) -> Result<Vec<Names>> {
        let mut climb = self.climb()?;
        blocks.into_iter().map(|block| Ok(best(climb.everywhere(block)?))).collect()
    }

    /// The files and directories a block's of, by multihash: itself, and
    /// those it's a piece of, as names are found for.
    pub fn wholes_of(&self, block: Key<'_>) -> Result<HashSet<Vec<u8>>> {
        let climb = self.climb()?;
        let mut wholes = HashSet::from([block.to_bytes()]);
        if let Some(id) = self.db.lookup(block)? {
            for whole in climb.wholes(id)? {
                wholes.insert(climb.multihash(whole)?);
            }
        }
        Ok(wholes)
    }

    /// Every name a block's had, as `names_of` finds them, each with how
    /// it stands: not only those that stand best. One lot for each place
    /// it's in an anchor, with each path that place has: as many as there
    /// are mount points of the anchor.
    pub fn places_of(&self, block: Key<'_>) -> Result<Vec<Names>> {
        self.climb()?.places(block)
    }
}
