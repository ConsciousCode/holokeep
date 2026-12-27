//! `jobs/<name>/`: each standing job's program, inputs and output, as the
//! anchors they are, beside its file in the soup's `jobs/`. So what a job
//! reads and makes is found by what it's for, whether it's mounted
//! anywhere else or not.
//!
//! The folder's worked out from the job's file each time it's looked at,
//! and is only shown where nothing real has that name. It's read-only; what's
//! in it is the anchors themselves, so writing there writes to them:
//!
//! - `program`: the program, if it's an anchor or a block;
//! - `in/<name>`: each input, and the folder it's run on each file of;
//! - `out`: the anchor it sets to what it makes.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use fuser::{Errno, FileAttr};

use super::{Inode, Soup, store_errno};
use crate::export::Kind;
use crate::job::standing::{self, Given, Standing};
use crate::model::Link;
use crate::store::Catalog;
use crate::unixfs::Meta;

/// Which folder of a job's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// `jobs/<name>/`.
    Top,
    /// `jobs/<name>/in/`.
    In,
}

/// The names in a job's folder.
const PROGRAM: &str = "program";
const IN: &str = "in";
const OUT: &str = "out";

/// How many mount points a path is followed through, so a ring of them
/// ends.
const MOUNTS_MOST: usize = 32;

impl Soup {
    /// Whether a path of an anchor is the soup's `jobs/` as it is now,
    /// mount points followed.
    pub(super) fn is_jobs(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<bool, Errno> {
        // Most folders are neither, and this is asked of each listed
        if !(rel.as_os_str().is_empty() || rel.file_name() == Some(OsStr::new(crate::fs::JOBS))) {
            return Ok(false);
        }
        let Some(root) = Self::root(catalog)? else {
            return Ok(false);
        };
        let (at, path) = self.followed(catalog, root, PathBuf::from(crate::fs::JOBS))?;
        Ok(&at == anchor && path == rel)
    }

    /// Where a path of an anchor is, through the mount points on it.
    fn followed(&self, catalog: &Catalog, mut anchor: Link, mut rel: PathBuf) -> Result<(Link, PathBuf), Errno> {
        for _ in 0..MOUNTS_MOST {
            match self.through_mount_point(catalog, &anchor, &rel)? {
                Some((mounted, rest)) => (anchor, rel) = (mounted, rest),
                None => return Ok((anchor, rel)),
            }
        }
        Err(Errno::ELOOP)
    }

    /// The names of the soup's standing jobs that nothing of `taken` is
    /// named as, for their folders in `jobs/`.
    fn job_folders(catalog: &Catalog, taken: &[&[u8]]) -> Result<Vec<String>, Errno> {
        Ok(standing::listed(catalog).map_err(store_errno)?.into_iter().map(|(name, _)| name).filter(|name| !taken.contains(&name.as_bytes())).collect())
    }

    /// A standing job by its name, as its file is now.
    fn job(catalog: &Catalog, name: &str) -> Result<Standing, Errno> {
        let (_, file) = standing::listed(catalog).map_err(store_errno)?.into_iter().find(|(listed, _)| listed == name).ok_or(Errno::ENOENT)?;
        Standing::read(catalog, &file).map_err(|_| Errno::ENOENT)
    }

    /// `jobs/<name>` where nothing real has that name: a job's folder, if
    /// there's such a job.
    pub(super) fn job_named(&self, dir: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let Inode::Path(anchor, rel, _) = self.inode(dir)? else {
            return Err(Errno::ENOENT);
        };
        let catalog = self.catalog()?;
        let name = name.to_str().ok_or(Errno::ENOENT)?;
        if !self.is_jobs(&catalog, &anchor, &rel)? {
            return Err(Errno::ENOENT);
        }
        Self::job(&catalog, name)?;
        drop(catalog);
        let ino = self.inodes().of(Inode::Job(name.to_owned(), Part::Top, Some((dir, name.as_bytes().to_vec()))));
        Ok(self.attr_with(ino, &Kind::Directory(Meta::default()), false))
    }

    /// A directory's entries, and if it's the soup's `jobs/`, the
    /// standing jobs' folders, beside their files.
    pub(super) fn with_job_folders(&self, catalog: &Catalog, (dir, anchor, rel): (u64, &Link, &Path), mut entries: Vec<(Vec<u8>, Inode, Kind)>) -> Result<Vec<(Vec<u8>, Inode, Kind)>, Errno> {
        if self.is_jobs(catalog, anchor, rel)? {
            let taken: Vec<&[u8]> = entries.iter().map(|(name, ..)| name.as_slice()).collect();
            let folders = Self::job_folders(catalog, &taken)?;
            entries.extend(folders.into_iter().map(|job| {
                let name = job.as_bytes().to_vec();
                (name.clone(), Inode::Job(job, Part::Top, Some((dir, name))), Kind::Directory(Meta::default()))
            }));
        }
        Ok(entries)
    }

    /// What a name in a folder of a job's is, as kept.
    pub(super) fn job_entry(&self, catalog: &Catalog, dir: u64, (job, part): (&str, Part), name: &OsStr) -> Result<Inode, Errno> {
        let entries = self.job_entries(catalog, dir, job, part)?;
        entries.into_iter().find(|(named, _)| named.as_slice() == name.as_bytes()).map(|(_, inode)| inode).ok_or(Errno::ENOENT)
    }

    /// What's in a folder of a job's, by name, as kept: each a folder of
    /// its own, an anchor, a path in one, or a block.
    pub(super) fn job_entries(&self, catalog: &Catalog, dir: u64, name: &str, part: Part) -> Result<Vec<(Vec<u8>, Inode)>, Errno> {
        let job = Self::job(catalog, name)?;
        let mut entries = Vec::new();
        match part {
            Part::Top => {
                entries.extend(self.given(catalog, &job.program, dir, PROGRAM)?.map(|inode| (PROGRAM.as_bytes().to_vec(), inode)));
                if !job.inputs.is_empty() || job.each.is_some() {
                    entries.push((IN.as_bytes().to_vec(), Inode::Job(name.to_owned(), Part::In, Some((dir, IN.as_bytes().to_vec())))));
                }
                if let Some(out) = job.out {
                    entries.push((OUT.as_bytes().to_vec(), Inode::Path(out, PathBuf::new(), Some((dir, OUT.as_bytes().to_vec())))));
                }
            },
            Part::In => {
                for (input, given) in job.inputs.iter().chain(job.each.as_ref().map(|(input, folder)| (input, folder))) {
                    entries.extend(self.given(catalog, given, dir, input)?.map(|inode| (input.as_bytes().to_vec(), inode)));
                }
            },
        }
        Ok(entries)
    }

    /// What a program or input of a job's is, reached from its folder: an
    /// anchor, or what's at a path in one, as the mount has it; a block;
    /// or nothing, for the time it's given.
    fn given(&self, catalog: &Catalog, given: &Given, dir: u64, name: &str) -> Result<Option<Inode>, Errno> {
        let via = Some((dir, name.as_bytes().to_vec()));
        Ok(match given {
            Given::Cid(anchor) if crate::claim::is_anchor(anchor) => Some(Inode::Path(anchor.clone(), PathBuf::new(), via)),
            Given::Cid(cid) => Some(Inode::Node(cid.clone(), None)),
            Given::At { anchor, path } => {
                let (anchor, rel) = self.followed(catalog, anchor.clone(), PathBuf::from(path))?;
                // At an anchor's top, it's reached from here; further in,
                // it's the anchor's, as `anchors/` has it
                let via = if rel.as_os_str().is_empty() { via } else { None };
                Some(Inode::Path(anchor, rel, via))
            },
            Given::Every(_) => None,
        })
    }
}
