//! `name@=/`: where else what a name is, is, in the soup.
//!
//! A directory of symlinks, one for each place the block a name is has
//! been found at, as `Catalog::places_of` finds them: to where it is now,
//! else to the version under `@@/` that had it, else under `anchors/` or
//! `cid/` where nothing mounted names it. Each is named as that place
//! names it, and where two places use the same name, the one now (then
//! one mounted, then the first by path) keeps it, and the others have `~` and a mark of where
//! they point put before the extension, as `tags/` tells blocks apart.
//! `.@=` is the directory's own. Like `name@@`, it's never listed, and
//! only looked up where nothing has that name.
//!
//! Short names (see `crate::store::short`) are symlinks too: `cid/<short>`
//! to `cid/<cid>`, and `anchors/<short>` to `anchors/<anchor>`, which
//! `readlink` says in full.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use fuser::{Errno, FileAttr};

use super::{Inode, ROOT, Soup, store_errno};
use crate::cid::CidRef as _;
use crate::export::Kind;
use crate::model::Link;
use crate::store::Catalog;
use crate::store::names::Standing;
use crate::unixfs::Meta;

/// What's after a name to name where else what it is, is.
const SAME: &[u8] = b"@=";

/// How long what's in a `name@=/` is taken as still so: finding it climbs
/// through every version of what holds it, too slow to do again for each
/// entry `ls -l` asks after.
const PLACES_LIFE: Duration = Duration::from_secs(10);

/// What's in a `name@=/`: each entry's name, and where it points.
pub(super) type Places = Arc<Pointers>;

/// Names, and where each points.
type Pointers = Vec<(Vec<u8>, Vec<u8>)>;

impl Soup {
    /// What `name@=` or `.@=` in a directory is, if the name's there and
    /// is a block yet.
    pub(super) fn same_named(&self, dir: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let stem = name.as_bytes().strip_suffix(SAME).filter(|stem| !stem.is_empty()).ok_or(Errno::ENOENT)?;
        let of = if stem == b"." { dir } else { self.resolve(dir, OsStr::from_bytes(stem))?.ino.0 };
        let block = self.described(&*self.catalog()?, of)?.0.ok_or(Errno::ENOENT)?;
        let ino = self.inodes().of(Inode::Same(block, Some((dir, name.as_bytes().to_vec()))));
        Ok(self.attr_of(ino, &Kind::Directory(Meta::default())))
    }

    /// A CID, or an anchor if `anchor`, by its short name: a link to it in
    /// full, beside it. Nothing if no one, or more than one, ends so.
    pub(super) fn short_pointer(catalog: &Catalog, name: &OsStr, anchor: bool) -> Result<Inode, Errno> {
        let text = name.to_str().ok_or(Errno::ENOENT)?;
        let mut found = catalog.by_short(text).map_err(store_errno)?;
        found.retain(|cid| !anchor || crate::claim::is_anchor(cid));
        match found.as_slice() {
            [one] => Ok(Inode::Pointer(one.to_string().into_bytes())),
            _ => Err(Errno::ENOENT),
        }
    }

    /// What's in the `name@=/` of this inode number, of this block: as
    /// worked out at most `PLACES_LIFE` ago.
    pub(super) fn places(&self, catalog: &Catalog, ino: u64, block: &Link) -> Result<Places, Errno> {
        let known = self.places.lock().unwrap_or_else(PoisonError::into_inner).get(&ino).filter(|(when, _)| when.elapsed() < PLACES_LIFE).map(|(_, places)| Arc::clone(places));
        if let Some(places) = known {
            return Ok(places);
        }
        let places = Arc::new(self.find_places(catalog, ino, block)?);
        self.places.lock().unwrap_or_else(PoisonError::into_inner).insert(ino, (Instant::now(), Arc::clone(&places)));
        Ok(places)
    }

    fn find_places(&self, catalog: &Catalog, ino: u64, block: &Link) -> Result<Pointers, Errno> {
        let mut found = Vec::new();
        let wholes = catalog.wholes_of(block.multihash()).map_err(store_errno)?;
        for (path, standing) in catalog.places_of(block.multihash()).map_err(store_errno)? {
            let target = match standing {
                Standing::Now | Standing::Loose => Some(path.clone()),
                Standing::Older | Standing::Gone => crate::fs::version_holding(catalog, &path, &wholes).map_err(store_errno)?,
            };
            if let Some(target) = target {
                found.push((standing, path, target));
            }
        }
        // Those now first, and so on, those mounted before those under
        // `anchors/`, each lot by path as `places_of` has them
        found.sort_by_key(|(standing, path, _)| (*standing, path.starts_with("anchors")));
        // Up from the `name@=/` to the top: as many steps as it's deep
        let mut up = Vec::new();
        let mut at = ino;
        for _ in 0..65536 {
            if at == ROOT {
                break;
            }
            up.extend_from_slice(b"../");
            at = self.inodes().parent(at);
        }
        let mut taken = HashSet::new();
        let mut places = Vec::new();
        for (_, path, target) in found {
            let Some(name) = path.file_name() else {
                continue;
            };
            let target = target.as_os_str().as_bytes();
            let name = if taken.contains(name.as_bytes()) {
                use sha2::Digest as _;
                crate::tags::told_apart_by(name.as_bytes(), &crate::tags::marked(&sha2::Sha256::digest(target)))
            } else {
                name.as_bytes().to_vec()
            };
            if taken.insert(name.clone()) {
                places.push((name, [up.as_slice(), target].concat()));
            }
        }
        Ok(places)
    }
}
