//! `name@-tag/`: a folder that's an anchor, shown without what's tagged
//! `tag`, as `personal@-attic/`, so a program pointed at it (as Obsidian
//! is at a vault) sees only the rest. Several tags may be left out:
//! `personal@-attic,-big`. Tags are named as under `tags/`, `%2F` for a `/`.
//!
//! What's shown is the anchor itself, so it's written to as it is; only
//! what's looked up and listed leaves things out, at any depth, and through
//! mount points under it too. A folder that's tagged is left out with all
//! that's in it, so tagging one folder hides a whole tree. A mount point is
//! left out if its anchor's tagged (`hk tag add --anchor`) or what it is now.
//! Like `name@@` and `name@zip`, it's looked up only where nothing has that
//! name, and never listed.
//!
//! How it's reached carries it: everything under a path's mount point
//! has the name it was reached through (its `Via`), and that name, with
//! `@-…` after it, says what's left out. So nothing else of the mount
//! needs to know of it.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;

use fuser::{Errno, FileAttr, FileType};

use super::{At, Inode, Soup, Via, store_errno};
use crate::cid::CidRef as _;
use crate::export::Kind;
use crate::model::Link;
use crate::store::Catalog;

/// What comes between a name and the tags left out of it.
const WITHOUT: &[u8] = b"@-";

/// A name with tags to leave out after it.
pub(super) struct Without<'a> {
    /// The name itself.
    pub named: &'a [u8],
    /// What's after it: `@-attic,-big`.
    pub suffix: &'a [u8],
    /// The tags left out.
    pub tags: Vec<Link>,
}

/// A name's parts, if it has tags to leave out after it: each a `-` and a
/// tag's name, between commas.
pub(super) fn without(name: &[u8]) -> Option<Without<'_>> {
    let at = name.windows(WITHOUT.len()).rposition(|window| window == WITHOUT)?;
    let (named, suffix) = name.split_at_checked(at)?;
    if named.is_empty() {
        return None;
    }
    let terms = std::str::from_utf8(suffix.get(1..)?).ok()?;
    let tags = terms.split(',').map(|term| crate::claim::tag(&crate::tags::unshown(term.strip_prefix('-')?)?)).collect::<Option<Vec<_>>>()?;
    Some(Without { named, suffix, tags })
}

/// A mount point's name, without any tags to leave out after it.
pub(super) fn named(point: &[u8]) -> &[u8] {
    without(point).map_or(point, |without| without.named)
}

impl Soup {
    /// `name@-tag` where nothing has that name: the folder `name`, if it's
    /// an anchor's top, reached so.
    pub(super) fn filtered_named(&self, dir: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let parts = without(name.as_bytes()).ok_or(Errno::ENOENT)?;
        let base = self.resolve_here(dir, OsStr::from_bytes(parts.named), true)?;
        let Inode::Path(anchor, rel, _) = self.inode(base.ino.0)? else {
            return Err(Errno::ENOENT);
        };
        if base.kind != FileType::Directory || !rel.as_os_str().is_empty() {
            return Err(Errno::ENOENT);
        }
        let inode = Inode::Path(anchor, PathBuf::new(), Some((dir, name.as_bytes().to_vec())));
        let kind = self.kind(&*self.catalog()?, &inode)?;
        let writable = self.writes(&inode);
        let ino = self.inodes().of(inode);
        Ok(self.attr_with(ino, &kind, writable))
    }

    /// What a name in a directory is, as it's shown there: none if the
    /// directory's reached through a name leaving out tags it has, and if
    /// it's a mount point, reached so too.
    pub(super) fn unless_tagged(&self, catalog: &Catalog, dir: u64, name: &[u8], inode: Inode) -> Result<Inode, Errno> {
        let Inode::Path(_, _, Some((_, point))) = self.inode(dir)? else {
            return Ok(inode);
        };
        let Some(parts) = without(&point) else {
            return Ok(inode);
        };
        if self.tagged_any(catalog, &inode, &parts.tags)? {
            return Err(Errno::ENOENT);
        }
        Ok(match inode {
            Inode::Path(anchor, rel, Some((up, point))) if rel.as_os_str().is_empty() && up == dir && point == name => {
                Inode::Path(anchor, rel, Some((up, [name, parts.suffix].concat())))
            },
            inode => inode,
        })
    }

    /// A directory's entries, but those left out by the name it's reached
    /// through (see `unless_tagged`).
    pub(super) fn without_tagged(&self, catalog: &Catalog, dir: u64, entries: Vec<(Vec<u8>, Inode, Kind)>) -> Result<Vec<(Vec<u8>, Inode, Kind)>, Errno> {
        if !matches!(self.inode(dir)?, Inode::Path(_, _, Some((_, point))) if without(&point).is_some()) {
            return Ok(entries);
        }
        let mut kept = Vec::with_capacity(entries.len());
        for (name, inode, kind) in entries {
            match self.unless_tagged(catalog, dir, &name, inode) {
                Ok(inode) => kept.push((name, inode, kind)),
                Err(Errno::ENOENT) => {},
                Err(e) => return Err(e),
            }
        }
        Ok(kept)
    }

    /// Whether what an inode is has any of these tags: a mount point's
    /// anchor, or what it is now; a path's block, once committed.
    fn tagged_any(&self, catalog: &Catalog, inode: &Inode, tags: &[Link]) -> Result<bool, Errno> {
        let blocks = match inode {
            Inode::Path(anchor, rel, _) if rel.as_os_str().is_empty() => [Some(anchor.clone()), catalog.anchor_value(anchor).map_err(store_errno)?].into_iter().flatten().collect(),
            Inode::Path(anchor, rel, _) => match self.at(catalog, anchor, rel)? {
                Some(At::Base(cid, _)) => vec![cid],
                _ => Vec::new(),
            },
            Inode::Node(cid, _) => vec![cid.clone()],
            _ => Vec::new(),
        };
        let Some(claims) = catalog.claims() else {
            return Ok(false);
        };
        for block in blocks {
            if claims.tags(block.multihash()).map_err(store_errno)?.iter().any(|tag| tags.contains(tag)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Where something's reached through: a directory's inode number, and a
/// name in it.
type Reached = (u64, Vec<u8>);

/// A via moved by a rename, as `Inodes::via_moved` takes it: the same, if
/// it's what was renamed, with any tags left out kept after the new name.
pub(super) fn moved(via: &Via, (from, to): (&Reached, &Reached)) -> Option<Reached> {
    let (dir, point) = via.as_ref()?;
    if (dir, point) == (&from.0, &from.1) {
        return Some(to.clone());
    }
    let parts = without(point)?;
    (*dir == from.0 && parts.named == from.1.as_slice()).then(|| (to.0, [to.1.as_slice(), parts.suffix].concat()))
}
