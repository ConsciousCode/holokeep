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
//! What a file in a view is, is worked out of its block and the views gone
//! through to it, so a zip in a zip is `a.zip@zip/b.zip@zip/`. Nothing
//! that's read this way is kept in the soup.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::sync::{Arc, Mutex, PoisonError};

use fuser::{Errno, FileAttr, FileType};

use super::{Cached, Entry, Inode, Soup, Via, errno};
use crate::cid::{BaseCid as _, CidRef as _};
use crate::export::Kind;
use crate::model::Link;
use crate::store::Catalog;
use crate::unixfs::Meta;
use crate::view::{Bytes, Found, Inside, Lens, Node, Opened, Reading, gunzipped};

/// What's between a name and a view's.
const VIEW: u8 = b'@';

/// The longest target of a symlink in a view, as Linux has it.
const TARGET_MOST: u64 = 4095;

/// How many views deep one can go.
const DEEPEST: usize = 8;

/// How many names of archives are kept, over all those kept.
const NAMES_KEPT: usize = 1 << 20;

/// How many members being read are kept, each with up to 4 MiB of it.
const READING_KEPT: usize = 16;

/// How much of a file is read at a time, as its members may be small and
/// beside each other, and a read of any of a block is one of it all.
const STRETCH: usize = 256 << 10;
const STRETCH_64: u64 = 256 << 10;

/// How many of those stretches are kept: 16 MiB.
const STRETCHES_KEPT: usize = 64;

/// A file's bytes: a block's, or if it's been through views, each with the
/// path in it, what they come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Source {
    block: Link,
    steps: Vec<(Inside, Vec<u8>)>,
}

impl Source {
    /// What's at a path in a view of this.
    pub(super) fn within(&self, inside: Inside, path: Vec<u8>) -> Self {
        let mut steps = self.steps.clone();
        steps.push((inside, path));
        Self { block: self.block.clone(), steps }
    }

    /// It as bytes no other is.
    pub(super) fn key(&self) -> Vec<u8> {
        let mut key = self.block.to_bytes();
        for (inside, path) in &self.steps {
            key.push(VIEW);
            key.extend_from_slice(inside.name().as_bytes());
            key.push(0);
            key.extend_from_slice(path);
            key.push(0);
        }
        key
    }
}

/// What's kept of what's been read through views: blocks never change, so
/// none of it is ever stale, only bounded.
#[derive(Default)]
pub(super) struct Viewed {
    opened: Mutex<HashMap<Vec<u8>, Arc<Opened>>>,
    reading: Recent<Vec<u8>, Reading>,
    /// Stretches of the files views are of, by block and place.
    stretches: Recent<(Link, u64), [u8]>,
}

/// What's been used lately, what was used last at the end.
struct Recent<K, V: ?Sized>(Mutex<VecDeque<(K, Arc<V>)>>);

impl<K, V: ?Sized> Default for Recent<K, V> {
    fn default() -> Self { Self(Mutex::default()) }
}

impl<K: PartialEq, V: ?Sized> Recent<K, V> {
    fn get(&self, key: &K) -> Option<Arc<V>> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let found = kept.iter().position(|(had, _)| had == key).and_then(|at| kept.remove(at))?;
        let value = Arc::clone(&found.1);
        kept.push_back(found);
        drop(kept);
        Some(value)
    }

    /// Keep this, unless another's been kept as it meanwhile, and no more
    /// than `most`: what's kept.
    fn keep(&self, key: K, value: Arc<V>, most: usize) -> Arc<V> {
        if let Some(there) = self.get(&key) {
            return there;
        }
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push_back((key, Arc::clone(&value)));
        if kept.len() > most {
            kept.pop_front();
        }
        drop(kept);
        value
    }
}

/// A block's bytes, read a stretch at a time.
struct Stretched<'a> {
    src: Box<dyn Bytes + 'a>,
    block: Link,
    kept: &'a Recent<(Link, u64), [u8]>,
}

impl Bytes for Stretched<'_> {
    fn size(&self) -> io::Result<u64> { self.src.size() }

    fn read_at(&self, mut offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < size {
            let number = offset.div_euclid(STRETCH_64);
            let key = (self.block.clone(), number);
            let stretch = match self.kept.get(&key) {
                Some(stretch) => stretch,
                None => self.kept.keep(key, self.src.read_at(number.saturating_mul(STRETCH_64), STRETCH)?.into(), STRETCHES_KEPT),
            };
            let from = stretch.get(usize::try_from(offset.rem_euclid(STRETCH_64)).unwrap_or(usize::MAX)..).unwrap_or_default();
            let part = from.get(..size.saturating_sub(out.len())).unwrap_or(from);
            if part.is_empty() {
                break;
            }
            out.extend_from_slice(part);
            offset = offset.saturating_add(crate::dag::len64(part));
        }
        Ok(out)
    }
}

impl Viewed {
    /// What's kept of reading a member, for whoever reads it next.
    fn reading(&self, key: Vec<u8>) -> Arc<Reading> {
        self.reading.get(&key).unwrap_or_else(|| self.reading.keep(key, Arc::default(), READING_KEPT))
    }
}

/// What something in an archive is, but for where a symlink points.
fn kind_of(found: &Found) -> (FileType, u64, Meta) {
    match found {
        Found::Directory(member) => (FileType::Directory, 0, member.map(|member| member.meta).unwrap_or_default()),
        Found::File(member) if member.symlink => (FileType::Symlink, member.size, member.meta),
        Found::File(member) => (FileType::RegularFile, member.size, member.meta),
    }
}

impl Soup {
    /// What `name@` or `name@<view>` in a directory is, if the name's there
    /// and is a file the view can read.
    pub(super) fn views_named(&self, dir: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let bytes = name.as_bytes();
        let at = bytes.iter().rposition(|&byte| byte == VIEW).ok_or(Errno::ENOENT)?;
        let (stem, view) = bytes.split_at_checked(at).ok_or(Errno::ENOENT)?;
        let view = view.strip_prefix(&[VIEW]).ok_or(Errno::ENOENT)?;
        let inside = if view.is_empty() { None } else { Some(Inside::named(view).ok_or(Errno::ENOENT)?) };
        if stem.is_empty() || stem.ends_with(&[VIEW]) {
            return Err(Errno::ENOENT);
        }
        let source = self.source_named(dir, OsStr::from_bytes(stem))?;
        let via = Some((dir, bytes.to_vec()));
        let inode = match inside {
            None => Inode::Views(source, via),
            Some(inside) => {
                self.opened(&*self.catalog()?, &source, inside)?.ok_or(Errno::ENOENT)?;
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
        let Some((of, inside)) = crate::view::linked(target).and_then(|(of, view)| Some((of, Inside::named(view)?))) else {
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
        Ok(Some(Inode::View(Source { block, steps: Vec::new() }, inside, Vec::new(), via)))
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
            Inode::View(source, inside, path, _) if source.steps.len() < DEEPEST => Ok(source.within(inside, path)),
            Inode::View(..) => Err(Errno::ENOENT),
            _ => {
                let block = self.described(&*self.catalog()?, ino)?.0.ok_or(Errno::ENOENT)?;
                Ok(Source { block, steps: Vec::new() })
            },
        }
    }

    /// A source's bytes; none if it's no file that can be read.
    fn bytes_of<'a>(&'a self, src: &'a Cached<'a>, source: &Source) -> Result<Option<Box<dyn Bytes + 'a>>, Errno> {
        if !Lens::Unixfs.reads(source.block.codec()) {
            return Ok(None);
        }
        let Node::Bytes(whole) = Lens::Unixfs.read(src, &source.block).map_err(|e| errno(&e))? else {
            return Ok(None);
        };
        let mut bytes: Box<dyn Bytes + 'a> = Box::new(Stretched { src: whole, block: source.block.clone(), kept: &self.viewed.stretches });
        let mut so_far = Source { block: source.block.clone(), steps: Vec::new() };
        for (inside, path) in &source.steps {
            (so_far, bytes) = self.first(*inside, so_far, bytes)?;
            let Some(opened) = self.opened_in(&so_far, *inside, &*bytes)? else {
                return Ok(None);
            };
            let within = so_far.within(*inside, path.clone());
            bytes = match &*opened {
                Opened::File(_) if path.is_empty() => Box::new(gunzipped(bytes, self.viewed.reading(within.key()))),
                Opened::File(_) => return Ok(None),
                Opened::Tree(tree) => match tree.at(path) {
                    Some(Found::File(member)) => member.open(bytes, self.viewed.reading(within.key())),
                    _ => return Ok(None),
                },
            };
            so_far = within;
        }
        Ok(Some(bytes))
    }

    /// A source and its bytes once gone through whatever the view goes
    /// through first, as a gzipped tar's does gzip.
    fn first<'a>(&self, inside: Inside, source: Source, bytes: Box<dyn Bytes + 'a>) -> Result<(Source, Box<dyn Bytes + 'a>), Errno> {
        Ok(match inside.first(&*bytes).map_err(|e| errno(&e))? {
            Some(first) => {
                let source = source.within(first, Vec::new());
                let reading = self.viewed.reading(source.key());
                (source, Box::new(gunzipped(bytes, reading)))
            },
            None => (source, bytes),
        })
    }

    /// What a view finds in a source, if it can read it.
    fn opened(&self, catalog: &Catalog, source: &Source, inside: Inside) -> Result<Option<Arc<Opened>>, Errno> {
        if let Some(opened) = self.opened_kept(source, inside) {
            return Ok(Some(opened));
        }
        let src = Cached(catalog);
        let Some(bytes) = self.bytes_of(&src, source)? else {
            return Ok(None);
        };
        let (through, bytes) = self.first(inside, source.clone(), bytes)?;
        let opened = self.opened_in(&through, inside, &*bytes)?;
        // By what it was asked for as too, so it's found without its bytes
        if let Some(opened) = &opened
            && through != *source
        {
            self.keep_opened(source, inside, opened);
        }
        Ok(opened)
    }

    fn opened_kept(&self, source: &Source, inside: Inside) -> Option<Arc<Opened>> {
        self.viewed.opened.lock().unwrap_or_else(PoisonError::into_inner).get(&source.within(inside, Vec::new()).key()).cloned()
    }

    fn keep_opened(&self, source: &Source, inside: Inside, opened: &Arc<Opened>) {
        let names = |opened: &Opened| match opened {
            Opened::Tree(tree) => tree.names(),
            Opened::File(_) => 1,
        };
        let mut kept = self.viewed.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.values().map(|opened| names(opened)).sum::<usize>().saturating_add(names(opened)) > NAMES_KEPT {
            kept.clear();
        }
        kept.insert(source.within(inside, Vec::new()).key(), Arc::clone(opened));
    }

    /// As `opened`, of a source whose bytes these are, gone through what's
    /// first.
    fn opened_in(&self, source: &Source, inside: Inside, bytes: &dyn Bytes) -> Result<Option<Arc<Opened>>, Errno> {
        if let Some(opened) = self.opened_kept(source, inside) {
            return Ok(Some(opened));
        }
        let Some(opened) = inside.open(bytes).map_err(|e| errno(&e))?.map(Arc::new) else {
            return Ok(None);
        };
        self.keep_opened(source, inside, &opened);
        Ok(Some(opened))
    }

    /// What's at a path in a view of a source.
    pub(super) fn view_kind(&self, catalog: &Catalog, (source, inside): (&Source, Inside), path: &[u8]) -> Result<Kind, Errno> {
        // A directory, whatever's in it: not read to say so, as a linked
        // view is listed beside files nobody's opened
        if path.is_empty() && !inside.is_file() {
            return Ok(Kind::Directory(Meta::default()));
        }
        let opened = self.opened(catalog, source, inside)?.ok_or(Errno::EIO)?;
        let tree = match &*opened {
            Opened::Tree(tree) => tree,
            Opened::File(_) if !path.is_empty() => return Err(Errno::ENOTDIR),
            Opened::File(meta) => {
                let src = Cached(catalog);
                let bytes = self.bytes_of(&src, &source.within(inside, Vec::new()))?.ok_or(Errno::EIO)?;
                return Ok(Kind::File(bytes.size().map_err(|e| errno(&e))?, *meta));
            },
        };
        Ok(match kind_of(&tree.at(path).ok_or(Errno::ENOENT)?) {
            (FileType::Directory, _, meta) => Kind::Directory(meta),
            (FileType::Symlink, size, _) if size > TARGET_MOST => return Err(Errno::ENAMETOOLONG),
            (FileType::Symlink, size, _) => Kind::Symlink(self.view_read(&source.within(inside, path.to_vec()), 0, usize::try_from(size).unwrap_or_default())?),
            (_, size, meta) => Kind::File(size, meta),
        })
    }

    /// What a name in a view, or among those suggested, is.
    pub(super) fn in_view(&self, parent: Inode, name: &OsStr) -> Result<FileAttr, Errno> {
        let inode = match parent {
            Inode::View(source, inside, path, via) => {
                let path = if path.is_empty() { name.as_bytes().to_vec() } else { [path.as_slice(), b"/", name.as_bytes()].concat() };
                Inode::View(source, inside, path, via)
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
        match inode {
            Inode::View(source, inside, path, via) => {
                // One linked may be of an anchor that's no longer such a file
                let opened = self.opened(&catalog, &source, inside)?.ok_or(Errno::ENOTDIR)?;
                let Opened::Tree(tree) = &*opened else {
                    return Err(Errno::ENOTDIR);
                };
                let mut inodes = self.inodes();
                Ok(tree.list(&path).into_iter().map(|(name, found)| {
                    let path = if path.is_empty() { name.to_vec() } else { [path.as_slice(), b"/", name].concat() };
                    (name.to_vec(), inodes.of(Inode::View(source.clone(), inside, path, via.clone())), kind_of(&found).0)
                }).collect())
            },
            Inode::Views(source, Some((_, named))) => {
                let src = Cached(&catalog);
                let Some(bytes) = self.bytes_of(&src, &source)? else {
                    return Ok(Vec::new());
                };
                let suggested = Inside::suggested(&*bytes).map_err(|e| errno(&e))?;
                let mut inodes = self.inodes();
                Ok(suggested.into_iter().map(|inside| {
                    let view = inside.name().as_bytes();
                    // Its own name has the `@` already
                    (view.to_vec(), inodes.of(Inode::Pointer([b"../", named.as_slice(), view].concat())), FileType::Symlink)
                }).collect())
            },
            _ => Err(Errno::ENOTDIR),
        }
    }

    /// Up to `size` bytes of a source from `offset`.
    pub(super) fn view_read(&self, source: &Source, offset: u64, size: usize) -> Result<Vec<u8>, Errno> {
        let catalog = self.catalog()?;
        let src = Cached(&catalog);
        let bytes = self.bytes_of(&src, source)?.ok_or(Errno::EISDIR)?;
        bytes.read_at(offset, size).map_err(|e| errno(&e))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct Counted<'a>(&'a [u8], &'a Cell<usize>);

    impl Bytes for Counted<'_> {
        fn size(&self) -> io::Result<u64> { Ok(crate::dag::len64(self.0)) }
        fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
            self.1.set(self.1.get().saturating_add(1));
            Ok(self.0.iter().copied().skip(usize::try_from(offset).expect("offset")).take(size).collect())
        }
    }

    /// Small reads beside each other are one read of what they're of, and
    /// any read is what it would be of the file itself.
    #[test]
    fn small_reads_beside_each_other_are_one() {
        let data: Vec<u8> = (0..=250).cycle().take(STRETCH * 2 + 1000).collect();
        let (kept, reads) = (Recent::default(), Cell::new(0));
        let block = crate::claim::tag("any").expect("block");
        let of = Stretched { src: Box::new(Counted(&data, &reads)), block, kept: &kept };
        for at in (0..STRETCH).step_by(1000) {
            let end = (at + 30).min(data.len());
            assert_eq!(of.read_at(u64::try_from(at).expect("offset"), 30).expect("read"), data[at..end]);
        }
        // The last begins in the first stretch and ends in the next
        assert!(reads.get() <= 2, "{} reads", reads.get());
        assert_eq!(of.read_at(1, data.len()).expect("read"), data[1..], "fewer at the end");
        assert_eq!(reads.get(), 3);
        assert_eq!(of.read_at(STRETCH_64 * 9, 5).expect("read"), b"");
    }
}
