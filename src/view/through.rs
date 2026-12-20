//! A file's bytes through however many views, and what's kept of them.
//!
//! What a file in a view is, is worked out of its block and the views gone
//! through to it, so a zip in a zip is a source as a file of its own is.
//! The mount and the commands read them the same way. Nothing that's read
//! this way is kept in the soup.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use super::{Bytes, Found, Inside, Lens, Node, Opened, Reading, gunzipped, invalid};
use crate::cid::{BaseCid as _, CidRef as _};
use crate::export::{Fetch, Kind};
use crate::model::Link;
use crate::unixfs::Meta;

/// The longest target of a symlink in a view, as Linux has it.
const TARGET_MOST: u64 = 4095;

/// How many views deep one can go.
const DEEPEST: usize = 8;

/// How many names of archives are kept, over all those kept.
const NAMES_KEPT: usize = 1 << 20;

/// How many members being read are kept, each with up to 4 MiB of it.
const READING_KEPT: usize = 16;

/// About how much memory those may take before the oldest go, as a WASM
/// view's may take a lot.
const READING_BYTES: usize = 128 << 20;

/// How much of a file is read at a time, as its members may be small and
/// beside each other, and a read of any of a block is one of it all.
const STRETCH: usize = 256 << 10;
const STRETCH_64: u64 = 256 << 10;

/// How many of those stretches are kept: 16 MiB.
const STRETCHES_KEPT: usize = 64;

/// A file's bytes: a block's, or if it's been through views, each with the
/// path in it, what they come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    block: Link,
    steps: Vec<(Inside, Vec<u8>)>,
}

impl Source {
    pub const fn new(block: Link) -> Self {
        Self { block, steps: Vec::new() }
    }

    /// The block it's of, through however many views.
    pub const fn block(&self) -> &Link { &self.block }

    /// The views gone through to it, each with the path in it.
    pub fn steps(&self) -> &[(Inside, Vec<u8>)] { &self.steps }

    /// What's at a path in a view of this, unless it's too many views deep.
    pub fn deeper(&self, inside: Inside, path: Vec<u8>) -> Option<Self> {
        (self.steps.len() < DEEPEST).then(|| self.within(inside, path))
    }

    /// What's at a path in a view of this.
    #[must_use]
    pub fn within(&self, inside: Inside, path: Vec<u8>) -> Self {
        let mut steps = self.steps.clone();
        steps.push((inside, path));
        Self { block: self.block.clone(), steps }
    }

    /// This gone through some views that each give one file, and the last of
    /// them, which is yet to be, unless it's too many deep.
    pub fn through(self, mut views: Vec<Inside>) -> Option<(Self, Inside)> {
        let last = views.pop()?;
        let source = views.into_iter().try_fold(self, |source, view| source.deeper(view, Vec::new()))?;
        Some((source, last))
    }

    /// It as bytes no other is.
    pub fn key(&self) -> Vec<u8> {
        let mut key = self.block.to_bytes();
        for (inside, path) in &self.steps {
            key.push(b'@');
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
pub struct Viewed {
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

impl<K, V> Recent<K, V> {
    /// Let go of what was used longest ago, till the rest take no more than
    /// `most`.
    fn drop_past(&self, most: usize, held: impl Fn(&V) -> usize) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        while kept.iter().map(|(_, value)| held(value)).sum::<usize>() > most {
            kept.pop_front();
        }
        drop(kept);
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
        self.reading.get(&key).unwrap_or_else(|| {
            self.reading.drop_past(READING_BYTES, Reading::held);
            self.reading.keep(key, Arc::default(), READING_KEPT)
        })
    }

    /// A source's bytes; none if it's no file that can be read.
    pub fn bytes<'a, S: Fetch>(&'a self, src: &'a S, source: &Source) -> io::Result<Option<Box<dyn Bytes + 'a>>> {
        if !Lens::Unixfs.reads(source.block.codec()) {
            return Ok(None);
        }
        let Node::Bytes(whole) = Lens::Unixfs.read(src, &source.block)? else {
            return Ok(None);
        };
        let mut bytes: Box<dyn Bytes + 'a> = Box::new(Stretched { src: whole, block: source.block.clone(), kept: &self.stretches });
        let mut so_far = Source { block: source.block.clone(), steps: Vec::new() };
        for (inside, path) in &source.steps {
            (so_far, bytes) = self.first(inside, so_far, bytes)?;
            let Some(opened) = self.opened_in(&so_far, inside, &*bytes)? else {
                return Ok(None);
            };
            let within = so_far.within(inside.clone(), path.clone());
            bytes = match &*opened {
                Opened::File(_, way) if path.is_empty() => inside.contents(bytes, *way, self.reading(within.key())),
                Opened::File(..) => return Ok(None),
                Opened::Tree(tree) => match tree.at(path) {
                    Some(Found::File(member)) => member.open(bytes, self.reading(within.key())),
                    _ => return Ok(None),
                },
            };
            so_far = within;
        }
        Ok(Some(bytes))
    }

    /// A source and its bytes once gone through whatever the view goes
    /// through first, as a gzipped tar's does gzip.
    fn first<'a>(&self, inside: &Inside, source: Source, bytes: Box<dyn Bytes + 'a>) -> io::Result<(Source, Box<dyn Bytes + 'a>)> {
        Ok(match inside.first(&*bytes)? {
            Some(first) => {
                let source = source.within(first, Vec::new());
                let reading = self.reading(source.key());
                (source, Box::new(gunzipped(bytes, reading)))
            },
            None => (source, bytes),
        })
    }

    /// A source as a view is to read it: a tar packed some way that isn't
    /// built in, gone through which of these programs unpacks it. What's
    /// built in goes through itself (see `Inside::first`).
    pub fn unpacked<S: Fetch>(&self, src: &S, source: Source, inside: &Inside, programs: impl FnOnce() -> Vec<(String, Inside)>) -> io::Result<Source> {
        if *inside != Inside::Tar || self.opened_kept(&source, inside).is_some() {
            return Ok(source);
        }
        let Some(bytes) = self.bytes(src, &source)? else {
            return Ok(source);
        };
        if inside.first(&*bytes)?.is_some() || inside.begun(&*bytes)? {
            return Ok(source);
        }
        let programs = programs();
        Ok(Inside::unpacks(programs.iter().map(|(_, program)| program), &*bytes)?.and_then(|program| source.deeper(program.clone(), Vec::new())).unwrap_or(source))
    }

    /// What a view finds in a source, if it can read it.
    pub fn opened<S: Fetch>(&self, src: &S, source: &Source, inside: &Inside) -> io::Result<Option<Arc<Opened>>> {
        if let Some(opened) = self.opened_kept(source, inside) {
            return Ok(Some(opened));
        }
        let Some(bytes) = self.bytes(src, source)? else {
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

    fn opened_kept(&self, source: &Source, inside: &Inside) -> Option<Arc<Opened>> {
        self.opened.lock().unwrap_or_else(PoisonError::into_inner).get(&source.within(inside.clone(), Vec::new()).key()).cloned()
    }

    fn keep_opened(&self, source: &Source, inside: &Inside, opened: &Arc<Opened>) {
        let names = |opened: &Opened| match opened {
            Opened::Tree(tree) => tree.names(),
            Opened::File(..) => 1,
        };
        let mut kept = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.values().map(|opened| names(opened)).sum::<usize>().saturating_add(names(opened)) > NAMES_KEPT {
            kept.clear();
        }
        kept.insert(source.within(inside.clone(), Vec::new()).key(), Arc::clone(opened));
    }

    /// As `opened`, of a source whose bytes these are, gone through what's
    /// first.
    fn opened_in(&self, source: &Source, inside: &Inside, bytes: &dyn Bytes) -> io::Result<Option<Arc<Opened>>> {
        if let Some(opened) = self.opened_kept(source, inside) {
            return Ok(Some(opened));
        }
        let Some(opened) = inside.open(bytes)?.map(Arc::new) else {
            return Ok(None);
        };
        self.keep_opened(source, inside, &opened);
        Ok(Some(opened))
    }

    /// What's at a path in a view of a source. A view that's a directory
    /// is one whatever's in it: it's not read to say so, as a linked one is
    /// listed beside files nobody's opened.
    pub fn kind<S: Fetch>(&self, src: &S, (source, inside): (&Source, &Inside), path: &[u8]) -> io::Result<Kind> {
        if path.is_empty() && !inside.is_file() {
            return Ok(Kind::Directory(Meta::default()));
        }
        let opened = self.opened(src, source, inside)?.ok_or_else(|| cant(inside))?;
        let tree = match &*opened {
            Opened::Tree(tree) => tree,
            Opened::File(..) if !path.is_empty() => return Err(io::ErrorKind::NotADirectory.into()),
            Opened::File(meta, _) => {
                let bytes = self.bytes(src, &source.within(inside.clone(), Vec::new()))?.ok_or_else(|| cant(inside))?;
                return Ok(Kind::File(bytes.size()?, *meta));
            },
        };
        Ok(match tree.at(path).ok_or(io::ErrorKind::NotFound)? {
            Found::Directory(member) => Kind::Directory(member.map(|member| member.meta).unwrap_or_default()),
            Found::File(member) if member.symlink && member.size > TARGET_MOST => return Err(io::ErrorKind::InvalidFilename.into()),
            Found::File(member) if member.symlink => Kind::Symlink(self.read(src, &source.within(inside.clone(), path.to_vec()), 0, usize::try_from(member.size).unwrap_or_default())?),
            Found::File(member) => Kind::File(member.size, member.meta),
        })
    }

    /// What's in a directory of a view, by name.
    pub fn list<S: Fetch>(&self, src: &S, (source, inside): (&Source, &Inside), path: &[u8]) -> io::Result<Vec<(Vec<u8>, What)>> {
        // One linked may be of an anchor that's no longer such a file
        let opened = self.opened(src, source, inside)?.ok_or(io::ErrorKind::NotADirectory)?;
        let Opened::Tree(tree) = &*opened else {
            return Err(io::ErrorKind::NotADirectory.into());
        };
        Ok(tree.list(path).into_iter().map(|(name, found)| {
            (name.to_vec(), match found {
                Found::Directory(_) => What::Directory,
                Found::File(member) if member.symlink => What::Symlink,
                Found::File(_) => What::File,
            })
        }).collect())
    }

    /// Up to `size` bytes of a source from `offset`.
    pub fn read<S: Fetch>(&self, src: &S, source: &Source, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        self.bytes(src, source)?.ok_or(io::ErrorKind::IsADirectory)?.read_at(offset, size)
    }

    /// The names of the views suggested for a source, of these.
    pub fn suggested<S: Fetch>(&self, src: &S, source: &Source, among: &[(String, Inside)]) -> io::Result<Vec<String>> {
        self.bytes(src, source)?.map_or_else(|| Ok(Vec::new()), |bytes| Inside::suggested(among, &*bytes))
    }
}

/// What a name in a view is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    File,
    Directory,
    Symlink,
}

fn cant(inside: &Inside) -> io::Error {
    invalid(format!("not something {} can open", inside.name()))
}

/// A path's name split where a view's may be asked for: the name before its
/// last `@`, and what's after that.
pub fn asked(name: &[u8]) -> Option<(&[u8], &[u8])> {
    let (stem, view) = name.split_at_checked(name.iter().rposition(|&byte| byte == b'@')?)?;
    (!stem.is_empty() && !stem.ends_with(b"@")).then_some((stem, view.strip_prefix(b"@")?))
}

/// A path in a view with a name after it.
pub fn below(path: &[u8], name: &[u8]) -> Vec<u8> {
    if path.is_empty() { name.to_vec() } else { [path, b"/", name].concat() }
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
