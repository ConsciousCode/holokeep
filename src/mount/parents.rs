//! `name@^/`: the directories what a name is, is in, wherever that is.
//!
//! A directory of symlinks, one for each directory the block a name is
//! has been found in, as `Catalog::places_of` finds them: to the
//! directory as it is, if it has it now; else to the version of it under
//! `@@/` that had it; else under `anchors/` or `cid/` where nothing
//! mounted names it. A directory reached through two mount points of its
//! anchor is one, at the better path: one now, then one mounted. Each is
//! named as the directory is, or by the short name of its anchor or CID if
//! it has no name of its own (the top, an unmounted anchor's, a kept loose
//! directory). Where two use the same name, the first keeps it, and the
//! others have `~` and a mark of where they point after it. `.@^` is the
//! directory's own. Like `name@@`, it's never listed, and only looked up
//! where nothing has that name.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use fuser::{Errno, FileAttr};

use super::{Inode, ROOT, Soup, store_errno};
use crate::cid::CidRef as _;
use crate::export::Kind;
use crate::model::Link;
use crate::store::Catalog;
use crate::store::names::{Names, Standing};
use crate::store::short::Short;
use crate::unixfs::Meta;

/// What's after a name to name the directories what it is, is in.
pub(super) const PARENTS: &[u8] = b"@^";

/// How long what's in a `name@^/` is taken as still so: finding it climbs
/// through every version of what holds it, too slow to do again for each
/// entry `ls -l` asks after.
const PARENTS_LIFE: Duration = Duration::from_secs(10);

/// What's in a `name@^/`: each entry's name, and where it points.
pub(super) type Parents = Arc<Pointers>;

/// Names, and where each points.
type Pointers = Vec<(Vec<u8>, Vec<u8>)>;

/// The path of one place a block is, of those it has, that's best to go
/// to: one now, then one not under `anchors/`, then the first.
fn best(place: Names) -> Option<(PathBuf, Standing)> {
    place.into_iter().min_by_key(|(path, standing)| (*standing, path.starts_with("anchors")))
}

impl Soup {
    /// What `name@^` or `.@^` in a directory is, if the name's there and
    /// is a block yet.
    pub(super) fn parents_named(&self, dir: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let stem = name.as_bytes().strip_suffix(PARENTS).filter(|stem| !stem.is_empty()).ok_or(Errno::ENOENT)?;
        let of = if stem == b"." { dir } else { self.resolve(dir, OsStr::from_bytes(stem))?.ino.0 };
        let block = self.described(&*self.catalog()?, of)?.0.ok_or(Errno::ENOENT)?;
        let ino = self.inodes().of(Inode::Parents(block, Some((dir, name.as_bytes().to_vec()))));
        Ok(self.attr_of(ino, &Kind::Directory(Meta::default())))
    }

    /// What a name in the `name@^/` of this inode number is: a symlink to
    /// where it says.
    pub(super) fn parent_entry(&self, catalog: &Catalog, ino: u64, block: &Link, name: &OsStr) -> Result<Inode, Errno> {
        let parents = self.parents_of(catalog, ino, block)?;
        let (_, target) = parents.iter().find(|(named, _)| named.as_slice() == name.as_bytes()).ok_or(Errno::ENOENT)?;
        Ok(Inode::Pointer(target.clone()))
    }

    /// What's in the `name@^/` of this inode number, of this block: as
    /// worked out at most `PARENTS_LIFE` ago.
    pub(super) fn parents_of(&self, catalog: &Catalog, ino: u64, block: &Link) -> Result<Parents, Errno> {
        let known = self.parents.lock().unwrap_or_else(PoisonError::into_inner).get(&ino).filter(|(when, _)| when.elapsed() < PARENTS_LIFE).map(|(_, parents)| Arc::clone(parents));
        if let Some(parents) = known {
            return Ok(parents);
        }
        let parents = Arc::new(self.find_parents(catalog, ino, block)?);
        self.parents.lock().unwrap_or_else(PoisonError::into_inner).insert(ino, (Instant::now(), Arc::clone(&parents)));
        Ok(parents)
    }

    fn find_parents(&self, catalog: &Catalog, ino: u64, block: &Link) -> Result<Pointers, Errno> {
        let wholes = catalog.wholes_of(block.multihash()).map_err(store_errno)?;
        let mut found = Vec::new();
        for place in catalog.places_of(block.multihash()).map_err(store_errno)? {
            let Some((path, standing)) = best(place) else {
                continue;
            };
            let Some(folder) = path.parent().map(Path::to_path_buf) else {
                continue;
            };
            let target = match standing {
                Standing::Now | Standing::Loose => Some(folder.clone()),
                Standing::Older | Standing::Gone => crate::fs::folder_holding(catalog, &path, &wholes).map_err(store_errno)?,
            };
            if let (Some(name), Some(target)) = (folder_name(catalog, &folder)?, target) {
                found.push((standing, path, name, target));
            }
        }
        // Those now first, and so on, those mounted before those under
        // `anchors/`, each lot by path
        found.sort_by(|(standing, path, ..), (other, then, ..)| (standing, path.starts_with("anchors"), path).cmp(&(other, then.starts_with("anchors"), then)));
        // Up from the `name@^/` to the top: as many steps as it's deep
        let mut up = Vec::new();
        let mut at = ino;
        for _ in 0..65536 {
            if at == ROOT {
                break;
            }
            up.extend_from_slice(b"../");
            at = self.inodes().parent(at);
        }
        let (mut names, mut targets) = (HashSet::new(), HashSet::new());
        let mut parents = Vec::new();
        for (_, _, name, target) in found {
            let target = target.as_os_str().as_bytes().to_vec();
            if !targets.insert(target.clone()) {
                continue;
            }
            let name = if names.contains(&name) {
                use sha2::Digest as _;
                [name.as_slice(), b"~", crate::tags::marked(&sha2::Sha256::digest(&target)).as_bytes()].concat()
            } else {
                name
            };
            if names.insert(name.clone()) {
                // The top is the top, with no `/` after it
                let to = if target.is_empty() { up.strip_suffix(b"/").unwrap_or(&up).to_vec() } else { [up.as_slice(), &target].concat() };
                parents.push((name, to));
            }
        }
        Ok(parents)
    }
}

/// What a directory a block's in is called in its `name@^/`: its name; or
/// for the top, an unmounted anchor's, or a directory under `cid/`, the
/// short name of its anchor or CID. None for `anchors/` or `cid/` itself.
fn folder_name(catalog: &Catalog, folder: &Path) -> Result<Option<Vec<u8>>, Errno> {
    let parts: Vec<&OsStr> = folder.components().filter_map(|part| if let Component::Normal(part) = part { Some(part) } else { None }).collect();
    let short = |cid: &OsStr| cid.to_str().and_then(|cid| cid.parse::<Link>().ok()).map(|cid| Short(&cid).to_string().into_bytes());
    Ok(match parts.as_slice() {
        [] => catalog.root_anchor().map_err(store_errno)?.map(|root| Short(&root).to_string().into_bytes()),
        [top] if *top == "anchors" || *top == "cid" => None,
        [top, cid] if *top == "anchors" || *top == "cid" => short(cid),
        [.., name] => Some(name.as_bytes().to_vec()),
    })
}
