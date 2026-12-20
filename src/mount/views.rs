//! `name@<view>/`: a file opened up by a view, as `photos.zip@zip/`, and
//! `name@/`: which views look likely to open it.
//!
//! A view asked for by name is always tried, whatever the file looks like:
//! nothing decides for anyone what a file really is, as a `.docx` is both a
//! zip and a document. `name@/` only suggests, with a symlink to each
//! `name@<view>` for the views whose files begin as this one does. Both
//! are read-only, never listed, and only looked up where nothing has that
//! name, as `name@@` is; and an `@` with no view's name after it is only a
//! letter, so `first.last@gmail.com` is never anything else.
//!
//! A view linked by `hk view` is a symlink this shows as the view itself, as
//! it shows a mount point as its anchor.
//!
//! What's in a view is read by `view::through`, as `hk cat` reads it too.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;

use fuser::{Errno, FileAttr, FileType};

use super::{Cached, Entry, Inode, Soup, Via, errno, store_errno};
use crate::store::Catalog;
use crate::view::through::{Source, What, asked, below};

impl Soup {
    /// What `name@` or `name@<view>` in a directory is, if the name's there
    /// and is a file the view can read.
    pub(super) fn views_named(&self, dir: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let bytes = name.as_bytes();
        let (stem, view) = asked(bytes).ok_or(Errno::ENOENT)?;
        let source = self.source_named(dir, OsStr::from_bytes(stem))?;
        let inside = if view.is_empty() { None } else { Some(crate::fs::view_named(&*self.catalog()?, view).map_err(store_errno)?.ok_or(Errno::ENOENT)?) };
        let via = Some((dir, bytes.to_vec()));
        let inode = match inside {
            None => Inode::Views(source, via),
            Some(inside) => {
                let source = {
                    let catalog = self.catalog()?;
                    self.viewed.unpacked(&Cached(&catalog), source, &inside, || crate::fs::views(&catalog)).map_err(|e| errno(&e))?
                };
                self.viewed.opened(&Cached(&*self.catalog()?), &source, &inside).map_err(|e| errno(&e))?.ok_or(Errno::ENOENT)?;
                Inode::View(source, inside, Vec::new(), via)
            },
        };
        let ino = self.inodes().of(inode);
        self.attr(ino)
    }

    /// What a symlink in `dir` is, if it's a view linked by `hk view`, of
    /// contents or of what an anchor is now: none if the view's not known
    /// here, or what it's of isn't here to be had. What it's of isn't
    /// opened till something's looked up in it.
    pub(super) fn view_linked(&self, catalog: &Catalog, dir: u64, target: &[u8], via: Via) -> Result<Option<Inode>, Errno> {
        // One whose program can't be had or run is shown as a symlink
        let Some((of, views)) = crate::fs::views_linked(catalog, target).ok().flatten() else {
            return Ok(None);
        };
        let block = if crate::claim::is_anchor(&of) {
            Self::anchor_root(catalog, &self.as_seen_in(catalog, dir, of)?)?
        } else {
            Some(of)
        };
        let Some(block) = block else {
            return Ok(None);
        };
        if !self.reachable(catalog, &block)? {
            return Ok(None);
        }
        Ok(Source::new(block).through(views).map(|(source, inside)| Inode::View(source, inside, Vec::new(), via)))
    }

    /// The file a name in a directory is, if it's a block yet or is in a
    /// view itself.
    fn source_named(&self, dir: u64, name: &OsStr) -> Result<Source, Errno> {
        let attr = self.resolve(dir, name)?;
        let ino = attr.ino.0;
        match self.inode(ino)? {
            // A short name, linking to the full one beside it
            Inode::Pointer(target) if !target.contains(&b'/') => self.source_named(dir, OsStr::from_bytes(&target)),
            _ if attr.kind != FileType::RegularFile => Err(Errno::ENOENT),
            Inode::View(source, inside, path, _) => source.deeper(inside, path).ok_or(Errno::ENOENT),
            _ => {
                let block = self.described(&*self.catalog()?, ino)?.0.ok_or(Errno::ENOENT)?;
                Ok(Source::new(block))
            },
        }
    }

    /// What a name in a view, or among those suggested, is.
    pub(super) fn in_view(&self, parent: Inode, name: &OsStr) -> Result<FileAttr, Errno> {
        let inode = match parent {
            Inode::View(source, inside, path, via) => {
                Inode::View(source, inside, below(&path, name.as_bytes()), via)
            },
            parent => {
                self.view_list(parent)?.into_iter().find(|(there, ..)| there == name.as_bytes()).map(|(_, ino, _)| self.inode(ino)).ok_or(Errno::ENOENT)??
            },
        };
        let kind = self.kind(&*self.catalog()?, &inode)?;
        let ino = self.inodes().of(inode);
        Ok(self.attr_of(ino, &kind))
    }

    /// What's in a directory of a view, or the views suggested.
    pub(super) fn view_list(&self, inode: Inode) -> Result<Vec<Entry>, Errno> {
        let catalog = self.catalog()?;
        let src = Cached(&catalog);
        match inode {
            Inode::View(source, inside, path, via) => {
                let listed = self.viewed.list(&src, (&source, &inside), &path).map_err(|e| errno(&e))?;
                let mut inodes = self.inodes();
                Ok(listed.into_iter().map(|(name, what)| {
                    let ino = inodes.of(Inode::View(source.clone(), inside.clone(), below(&path, &name), via.clone()));
                    (name, ino, match what {
                        What::File => FileType::RegularFile,
                        What::Directory => FileType::Directory,
                        What::Symlink => FileType::Symlink,
                    })
                }).collect())
            },
            Inode::Views(source, Some((_, named))) => {
                let suggested = self.viewed.suggested(&src, &source, &crate::fs::views(&catalog)).map_err(|e| errno(&e))?;
                let mut inodes = self.inodes();
                Ok(suggested.into_iter().map(|view| {
                    let view = view.as_bytes();
                    // Its own name has the `@` already
                    (view.to_vec(), inodes.of(Inode::Pointer([b"../", named.as_slice(), view].concat())), FileType::Symlink)
                }).collect())
            },
            _ => Err(Errno::ENOTDIR),
        }
    }
}
