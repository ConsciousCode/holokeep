//! Read UnixFS back out, like `ipfs cat` and `ipfs get`.
//!
//! DAGs come from anywhere, so nothing in one is trusted: entry names
//! which could escape the destination are refused, nothing is written
//! through an existing path, and depth is bounded.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::cid::{BaseCid, CidRef as _, DAG_PB_CODEC, RAW_CODEC};
use crate::hamt;
use crate::model::Link;
use crate::multihash::MultihashFunc;
use crate::pb::PbNode;
use crate::store::Catalog;
use crate::unixfs::{DataBuf, DataType, Meta};

/// Deeper than any sane DAG, shallow enough not to overflow the stack.
pub const MAX_DEPTH: usize = 1024;

/// Somewhere to get verified blocks from.
pub trait Fetch {
    /// A block's bytes, which must match its CID.
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>>;

    /// Blocks about to be fetched, so a source that gets them from
    /// elsewhere can ask for them all at once rather than one by one.
    fn prefetch(&self, _cids: &[Link]) {}

    /// A UnixFS layout of the file a whole CID names, a raw one which
    /// isn't a block here: one a `same` claim says is the same, read as a
    /// file (see `same`). None if it's a block, or nothing says so.
    fn same_file(&self, _cid: &Link) -> io::Result<Option<Link>> {
        Ok(None)
    }

    /// Whether a block's a directory, which a raw one can't be. A source
    /// may know without decoding it again.
    fn is_dir(&self, cid: &Link) -> io::Result<bool>
    where
        Self: Sized,
    {
        if cid.codec() == RAW_CODEC {
            return Ok(false);
        }
        Ok(stat(self, cid)?.is_dir())
    }

    /// A directory's entry by name, as its block and the size it's said to
    /// be. A source may find it without reading the directory again.
    fn entry(&self, dir: &Link, name: &[u8]) -> io::Result<Option<(Link, Option<u64>)>>
    where
        Self: Sized,
    {
        find(self, dir, name)
    }
}

impl Fetch for Catalog {
    /// A block here, or, if the catalog fetches through a node, fetched.
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
        let missing = || not_found(self, cid);
        // A block in a file of a mount's being moved out as that's written
        // over: where it was looked up, it's gone, and looking again finds it
        let got = match self.get_block(cid) {
            Err(crate::store::Error::Corrupt(_) | crate::store::Error::Stale(_) | crate::store::Error::Missing(_)) => self.get_block(cid),
            got => got,
        };
        let block = match got {
            Ok(Some(block)) => block,
            Ok(None) if self.fetch_missing(std::slice::from_ref(cid)) => match self.get_block(cid) {
                Ok(Some(block)) => block,
                Ok(None) => return Err(missing()),
                Err(e) => return Err(io::Error::other(e)),
            },
            Ok(None) => return Err(missing()),
            Err(e) => return Err(io::Error::other(e)),
        };
        // Read for this node's own ends: serving members and Amino read
        // round this
        self.note_use(cid);
        Ok(block.into_data().into_vec())
    }

    /// One whose root is here, if any is: so a whole CID is read through
    /// what was kept, or else fetched as blocks, each checked as it comes.
    /// If nothing here says what it's the same as, and the catalog fetches
    /// through a node, it's asked for: as a block, or a layout of it
    /// members say it's the same as (see `net::blocks`).
    fn same_file(&self, cid: &Link) -> io::Result<Option<Link>> {
        use crate::cid::CidRef as _;
        use crate::store::BlockIndex as _;
        if cid.codec() != RAW_CODEC || cid.hashcode() == crate::block::IDENTITY || self.has(cid.multihash()).map_err(io::Error::other)? {
            return Ok(None);
        }
        let mut layouts = self.layouts(cid)?;
        // Asked for, as a block or a whole file, it's not asked for again
        if layouts.is_empty() && self.ask_for_missing(std::slice::from_ref(cid)).is_some() {
            if self.has(cid.multihash()).map_err(io::Error::other)? {
                return Ok(None);
            }
            layouts = self.layouts(cid)?;
            if layouts.is_empty() {
                // Neither it nor a layout of it is anywhere
                return Err(not_found(self, cid));
            }
        }
        for layout in &layouts {
            if self.has(layout.multihash()).map_err(io::Error::other)? {
                return Ok(Some(layout.clone()));
            }
        }
        Ok(layouts.into_iter().next())
    }

    fn prefetch(&self, cids: &[Link]) {
        use crate::cid::CidRef as _;
        use crate::store::BlockIndex as _;
        let missing: Vec<Link> = cids.iter()
            .filter(|cid| cid.hashcode() != crate::block::IDENTITY && !self.has(cid.multihash()).unwrap_or(true))
            .cloned()
            .collect();
        if !missing.is_empty() {
            self.fetch_missing(&missing);
        }
    }
}

impl Catalog {
    /// The UnixFS layouts same claims here say a whole CID is the same as.
    fn layouts(&self, cid: &Link) -> io::Result<Vec<Link>> {
        let Some(claims) = self.claims() else {
            return Ok(Vec::new());
        };
        Ok(claims.same_as(cid, Some(crate::same::UNIXFS)).map_err(io::Error::other)?
            .into_iter()
            .filter(|layout| layout.codec() == DAG_PB_CODEC)
            .collect())
    }
}

/// That a block isn't here, nor could be fetched.
fn not_found(catalog: &Catalog, cid: &Link) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, match catalog.lost_at(cid) {
        Ok(Some(at)) => format!("block {cid} not found: reported lost as of {at}"),
        _ => format!("block {cid} not found"),
    })
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// A decoded UnixFS node.
enum Node {
    /// A raw leaf: file content.
    Raw(Vec<u8>),
    /// A dag-pb node: its data, its links as (CID, name), and the sizes
    /// its links say what they link to is, which is advisory.
    Pb { data: DataBuf, links: Vec<(Link, Vec<u8>)>, sizes: Vec<Option<u64>> },
}

fn load(src: &impl Fetch, cid: &Link) -> io::Result<Node> {
    // A whole file's CID, read through a layout of it; but not a layout
    // linking to it, as a one-chunk file's does, its leaf's CID being the
    // whole file's: that would be read through the layout again and again
    if cid.codec() == RAW_CODEC
        && let Some(layout) = src.same_file(cid)?
    {
        let node = decode(src, &layout)?;
        let links_to = matches!(&node, Node::Pb { links, .. } if links.iter().any(|(link, _)| link.multihash() == cid.multihash()));
        if !links_to {
            return Ok(node);
        }
    }
    decode(src, cid)
}

/// A block as UnixFS, as it's kept.
fn decode(src: &impl Fetch, cid: &Link) -> io::Result<Node> {
    let bytes = src.fetch(cid)?;
    match cid.codec() {
        RAW_CODEC => Ok(Node::Raw(bytes)),
        DAG_PB_CODEC => {
            let node = PbNode::decode(&bytes).map_err(|e| invalid(format!("{cid}: {e}")))?;
            let data = DataBuf::decode(node.data.ok_or_else(|| invalid(format!("{cid}: no UnixFS data")))?)
                .map_err(|e| invalid(format!("{cid}: {e}")))?;
            let links = node.links
                .iter()
                .map(|link| Ok((link.cid().map_err(|e| invalid(format!("{cid}: {e}")))?, link.name.unwrap_or_default().to_vec())))
                .collect::<io::Result<_>>()?;
            let sizes = node.links.iter().map(|link| link.tsize).collect();
            Ok(Node::Pb { data, links, sizes })
        },
        codec => Err(invalid(format!("{cid}: codec 0x{codec:x} isn't UnixFS"))),
    }
}

fn deeper(depth: usize) -> io::Result<usize> {
    if depth >= MAX_DEPTH {
        Err(invalid("DAG too deep"))
    }
    else {
        Ok(depth.saturating_add(1))
    }
}

/// Write a file's contents. A whole file's CID read through a layout of
/// it is checked once it's all written, and fails if it wasn't that.
pub fn cat(src: &impl Fetch, cid: &Link, out: &mut impl Write) -> io::Result<()> {
    match src.same_file(cid)? {
        Some(layout) => {
            let mut checked = Checked { out, hashed: crate::same::Hashed::default() };
            write_file(src, load(src, &layout)?, &mut checked, 0)?;
            checked.check(cid, &layout)
        },
        None => write_file(src, load(src, cid)?, out, 0),
    }
}

/// What's written, passed on and hashed, to check against a whole file's
/// CID once it's all written.
struct Checked<W> {
    out: W,
    hashed: crate::same::Hashed,
}

impl<W: Write> Write for Checked<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.out.write(buf)?;
        self.hashed.write_all(buf.get(..n).unwrap_or_default())?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> { self.out.flush() }
}

impl<W: Write> Checked<W> {
    fn check(&self, cid: &Link, layout: &Link) -> io::Result<()> {
        match self.hashed.matches(cid) {
            Ok(true) => Ok(()),
            Ok(false) => Err(invalid(format!("{layout} isn't {cid}, as it was said to be the same"))),
            Err(e) => Err(invalid(e.to_string())),
        }
    }
}

fn write_file(src: &impl Fetch, node: Node, out: &mut impl Write, depth: usize) -> io::Result<()> {
    match node {
        Node::Raw(bytes) => out.write_all(&bytes),
        Node::Pb { data, links, .. } => match data.data_type {
            // A file's content is its own data, then its children's
            DataType::File | DataType::Raw => {
                if let Some(bytes) = &data.data {
                    out.write_all(bytes)?;
                }
                let depth = deeper(depth)?;
                for (cid, _) in links {
                    write_file(src, load(src, &cid)?, out, depth)?;
                }
                Ok(())
            },
            DataType::Directory | DataType::HAMTShard => {
                Err(io::Error::new(io::ErrorKind::IsADirectory, "this is a directory, not a file"))
            },
            DataType::Symlink => Err(invalid("this is a symlink, not a file")),
            DataType::Metadata => Err(invalid("UnixFS metadata nodes aren't supported")),
        },
    }
}

/// Write whatever's at a CID to `dest`, which mustn't exist yet. A whole
/// file's CID read through a layout of it is checked, as `cat` does, and
/// what's written taken away if it wasn't that.
pub fn get(src: &impl Fetch, cid: &Link, dest: &Path) -> io::Result<()> {
    let Some(layout) = src.same_file(cid)? else {
        return write_entry(src, cid, dest, 0);
    };
    // create_new fails rather than following an existing symlink
    let file = io::BufWriter::new(File::create_new(dest)?);
    let mut checked = Checked { out: file, hashed: crate::same::Hashed::default() };
    let written = load(src, &layout)
        .and_then(|node| write_file(src, node, &mut checked, 0))
        .and_then(|()| checked.flush())
        .and_then(|()| checked.check(cid, &layout));
    if written.is_err() {
        // It made it, so it's its to take away
        let _ = fs::remove_file(dest);
    }
    written
}

fn write_entry(src: &impl Fetch, cid: &Link, dest: &Path, depth: usize) -> io::Result<()> {
    let node = load(src, cid)?;
    let data_type = match &node {
        Node::Raw(_) => DataType::Raw,
        Node::Pb { data, .. } => data.data_type,
    };
    match (data_type, node) {
        (DataType::File | DataType::Raw, node) => {
            let meta = match &node {
                Node::Pb { data, .. } => data.meta,
                Node::Raw(_) => Meta::default(),
            };
            // create_new fails rather than following an existing symlink
            let mut file = io::BufWriter::new(File::create_new(dest)?);
            write_file(src, node, &mut file, depth)?;
            file.flush()?;
            given_meta(file.get_ref(), meta)
        },
        (DataType::Directory, Node::Pb { data, links, .. }) => {
            fs::create_dir(dest)?;
            let depth = deeper(depth)?;
            for (cid, name) in links {
                write_entry(src, &cid, &dest.join(entry_name(&name)?), depth)?;
            }
            given_time(dest, data.meta)
        },
        (DataType::HAMTShard, Node::Pb { data, links, .. }) => {
            fs::create_dir(dest)?;
            write_shard(src, &data, links, dest, depth)?;
            given_time(dest, data.meta)
        },
        (DataType::Symlink, Node::Pb { data, .. }) => {
            let target = data.data.unwrap_or_default();
            std::os::unix::fs::symlink(OsStr::from_bytes(&target), dest)
        },
        _ => Err(invalid(format!("{cid}: unsupported UnixFS node"))),
    }
}

/// Write a HAMT shard's entries into `dest`, descending into child shards.
fn write_shard(src: &impl Fetch, data: &DataBuf, links: Vec<(Link, Vec<u8>)>, dest: &Path, depth: usize) -> io::Result<()> {
    let fanout = data.fanout
        .filter(|f| f.is_power_of_two() && (2..=1024).contains(f))
        .ok_or_else(|| invalid("HAMT shard with an invalid fanout"))?;
    // Link names start with the bucket index in hex, eg "FF" for 256
    let pad = format!("{:X}", fanout.saturating_sub(1)).len();
    let depth = deeper(depth)?;
    for (cid, name) in links {
        let (prefix, entry) = name.split_at_checked(pad)
            .ok_or_else(|| invalid("HAMT link name shorter than its prefix"))?;
        if !prefix.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid("HAMT link name without a hex prefix"));
        }
        if entry.is_empty() {
            match load(src, &cid)? {
                Node::Pb { data, links, .. } if data.data_type == DataType::HAMTShard => {
                    write_shard(src, &data, links, dest, depth)?;
                },
                _ => return Err(invalid(format!("{cid}: child shard isn't a HAMT shard"))),
            }
        }
        else {
            write_entry(src, &cid, &dest.join(entry_name(entry)?), depth)?;
        }
    }
    Ok(())
}

/// A directory entry name, if it can only name something in the directory.
pub(crate) fn entry_name(name: &[u8]) -> io::Result<&OsStr> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return Err(invalid(format!("refusing unsafe entry name {:?}", String::from_utf8_lossy(name))));
    }
    Ok(OsStr::from_bytes(name))
}

/// What's at a CID, as a filesystem sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A file of so many bytes, and its mode and mtime if its root says
    /// them. Blocks of other codecs read as their bytes.
    File(u64, Meta),
    /// A directory, and its mtime if its root says one.
    Directory(Meta),
    /// A symlink, to this target.
    Symlink(Vec<u8>),
}

impl Kind {
    /// Whether it's a directory, whatever its mtime.
    pub const fn is_dir(&self) -> bool {
        matches!(self, Self::Directory(_))
    }
}

/// What's at a CID.
pub fn stat(src: &impl Fetch, cid: &Link) -> io::Result<Kind> {
    if !matches!(cid.codec(), RAW_CODEC | DAG_PB_CODEC) {
        return Ok(Kind::File(len(&src.fetch(cid)?), Meta::default()));
    }
    match load(src, cid)? {
        Node::Raw(bytes) => Ok(Kind::File(len(&bytes), Meta::default())),
        Node::Pb { data, links, .. } => match data.data_type {
            DataType::File | DataType::Raw => Ok(Kind::File(file_size(src, &data, &links, 0)?, data.meta)),
            DataType::Directory | DataType::HAMTShard => Ok(Kind::Directory(data.meta)),
            DataType::Symlink => Ok(Kind::Symlink(data.data.unwrap_or_default())),
            DataType::Metadata => Err(invalid("UnixFS metadata nodes aren't supported")),
        },
    }
}

/// A file written out given the mode and mtime its root says, as `ipfs
/// get` does: permission bits only, never setuid, setgid or sticky, which
/// what's fetched has no say in.
pub(crate) fn given_meta(file: &File, meta: Meta) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(mode) = meta.mode {
        file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
    }
    if let Some(time) = meta.time() {
        file.set_times(fs::FileTimes::new().set_modified(time))?;
    }
    Ok(())
}

/// A directory written out given the mtime its root says, once all that's
/// in it is there, as each thing made in it moves it.
pub(crate) fn given_time(dir: &Path, meta: Meta) -> io::Result<()> {
    meta.time().map_or(Ok(()), |time| File::open(dir)?.set_times(fs::FileTimes::new().set_modified(time)))
}

fn len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// A file node's size: what it says, or else what its parts add up to.
fn file_size(src: &impl Fetch, data: &DataBuf, links: &[(Link, Vec<u8>)], depth: usize) -> io::Result<u64> {
    if let Some(size) = data.filesize {
        return Ok(size);
    }
    let mut size = len(data.data.as_deref().unwrap_or_default());
    if data.blocksizes.len() == links.len() {
        return Ok(data.blocksizes.iter().fold(size, |size, part| size.saturating_add(*part)));
    }
    let depth = deeper(depth)?;
    for (cid, _) in links {
        size = size.saturating_add(part_size(src, cid, depth)?);
    }
    Ok(size)
}

fn part_size(src: &impl Fetch, cid: &Link, depth: usize) -> io::Result<u64> {
    match load(src, cid)? {
        Node::Raw(bytes) => Ok(len(&bytes)),
        Node::Pb { data, links, .. } if matches!(data.data_type, DataType::File | DataType::Raw) => file_size(src, &data, &links, depth),
        Node::Pb { .. } => Err(invalid(format!("{cid}: part of a file isn't a file"))),
    }
}

/// A file's leaves, the blocks of its bytes, in order, each with where
/// in the file it starts. Raw leaves sized by their parents aren't
/// fetched.
pub fn leaves(src: &impl Fetch, cid: &Link) -> io::Result<Vec<(u64, Link)>> {
    let mut out = Vec::new();
    leaves_of(src, cid, 0, None, &mut out, 0)?;
    Ok(out)
}

/// A part of a file's leaves, from `offset`, and its size.
fn leaves_of(src: &impl Fetch, cid: &Link, offset: u64, size: Option<u64>, out: &mut Vec<(u64, Link)>, depth: usize) -> io::Result<u64> {
    if let (RAW_CODEC, Some(size)) = (cid.codec(), size) {
        out.push((offset, cid.clone()));
        return Ok(size);
    }
    match load(src, cid)? {
        Node::Raw(bytes) => {
            out.push((offset, cid.clone()));
            Ok(len(&bytes))
        },
        Node::Pb { data, links, .. } if matches!(data.data_type, DataType::File | DataType::Raw) => {
            if links.is_empty() {
                out.push((offset, cid.clone()));
                return file_size(src, &data, &links, depth);
            }
            let depth = deeper(depth)?;
            let sized = data.blocksizes.len() == links.len();
            let mut at = len(data.data.as_deref().unwrap_or_default());
            for (i, (child, _)) in links.iter().enumerate() {
                let size = data.blocksizes.get(i).copied().filter(|_| sized);
                at = at.saturating_add(leaves_of(src, child, offset.saturating_add(at), size, out, depth)?);
            }
            Ok(at)
        },
        Node::Pb { .. } => Err(invalid(format!("{cid}: not a file"))),
    }
}

/// Up to `size` bytes of a file from `offset`, fetching only the parts
/// of it they're in. Fewer at the end of the file.
pub fn read_at(src: &impl Fetch, cid: &Link, offset: u64, size: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(size.min(1 << 20));
    if matches!(cid.codec(), RAW_CODEC | DAG_PB_CODEC) {
        read_part(src, load(src, cid)?, offset, size, &mut out, 0)?;
    } else {
        take(&src.fetch(cid)?, offset, size, &mut out);
    }
    Ok(out)
}

/// Read what's wanted of a part of a file, `offset` into it.
fn read_part(src: &impl Fetch, node: Node, mut offset: u64, size: usize, out: &mut Vec<u8>, depth: usize) -> io::Result<()> {
    match node {
        Node::Raw(bytes) => {
            take(&bytes, offset, size, out);
            Ok(())
        },
        Node::Pb { data, links, .. } => match data.data_type {
            DataType::File | DataType::Raw => {
                let inline = data.data.as_deref().unwrap_or_default();
                take(inline, offset, size, out);
                offset = offset.saturating_sub(len(inline));
                let depth = deeper(depth)?;
                let sized = data.blocksizes.len() == links.len();
                if sized {
                    src.prefetch(&in_range(&links, &data.blocksizes, offset, size.saturating_sub(out.len())));
                }
                for (i, (cid, _)) in links.iter().enumerate() {
                    if out.len() >= size {
                        break;
                    }
                    let part = match data.blocksizes.get(i) {
                        Some(&part) if sized => part,
                        _ => part_size(src, cid, depth)?,
                    };
                    if offset >= part {
                        offset = offset.saturating_sub(part);
                        continue;
                    }
                    read_part(src, load(src, cid)?, offset, size, out, depth)?;
                    offset = 0;
                }
                Ok(())
            },
            DataType::Directory | DataType::HAMTShard => Err(io::Error::new(io::ErrorKind::IsADirectory, "this is a directory, not a file")),
            DataType::Symlink => Err(invalid("this is a symlink, not a file")),
            DataType::Metadata => Err(invalid("UnixFS metadata nodes aren't supported")),
        },
    }
}

/// The parts of a file a read of `size` bytes from `offset` past its
/// inline data is in.
fn in_range(links: &[(Link, Vec<u8>)], sizes: &[u64], offset: u64, size: usize) -> Vec<Link> {
    let end = offset.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
    let mut start = 0u64;
    let mut parts = Vec::new();
    for ((cid, _), part) in links.iter().zip(sizes) {
        let next = start.saturating_add(*part);
        if next > offset && start < end {
            parts.push(cid.clone());
        }
        if start >= end {
            break;
        }
        start = next;
    }
    parts
}

/// Add bytes from `offset` to `out`, up to `size` in all.
fn take(bytes: &[u8], offset: u64, size: usize, out: &mut Vec<u8>) {
    let Ok(start) = usize::try_from(offset) else {
        return;
    };
    if let Some(rest) = bytes.get(start..) {
        let wanted = size.saturating_sub(out.len()).min(rest.len());
        out.extend_from_slice(rest.get(..wanted).unwrap_or_default());
    }
}

/// An entry of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: Vec<u8>,
    pub cid: Link,
    /// The size the directory says what it links to is: for a raw block,
    /// the file's, if the directory's honest. Advisory only, since it isn't
    /// checked against the block.
    pub size: Option<u64>,
}

/// A directory's entries, a sharded one's gathered from its shards.
/// Names which could name anything outside it are left out.
///
/// What isn't raw among them is prefetched, being what a listing needs to
/// read to say what each entry is; a raw block is a file, whose size the
/// directory says.
pub fn list(src: &impl Fetch, cid: &Link) -> io::Result<Vec<Listed>> {
    let mut entries = Vec::new();
    match load(src, cid)? {
        Node::Pb { data, links, sizes } if data.data_type == DataType::Directory => {
            src.prefetch(&structure(&links));
            entries.extend(
                links.into_iter()
                    .zip(sizes)
                    .filter(|((_, name), _)| entry_name(name).is_ok())
                    .map(|((cid, name), size)| Listed { name, cid, size }),
            );
        },
        Node::Pb { data, links, sizes } if data.data_type == DataType::HAMTShard => list_shard(src, &data, links, sizes, &mut entries, 0)?,
        _ => return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("{cid} isn't a directory"))),
    }
    Ok(entries)
}

/// A directory's entry by name, as its block and the size it's said to be.
/// In a sharded one, only the shards the name's hash leads through are
/// read. None for a name which could name anything outside it.
pub fn find(src: &impl Fetch, dir: &Link, name: &[u8]) -> io::Result<Option<(Link, Option<u64>)>> {
    if entry_name(name).is_err() {
        return Ok(None);
    }
    let mut at = dir.clone();
    let mut depth = 0u32;
    loop {
        let Node::Pb { data, links, sizes } = load(src, &at)? else {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("{dir} isn't a directory")));
        };
        let mut named = links.into_iter().zip(sizes);
        match data.data_type {
            DataType::Directory if depth == 0 => return Ok(named.find(|((_, entry), _)| entry == name).map(|((cid, _), size)| (cid, size))),
            DataType::HAMTShard => {},
            _ if depth == 0 => return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("{dir} isn't a directory"))),
            _ => return Err(invalid(format!("{at}: child shard isn't a HAMT shard"))),
        }
        // One hashed some way that isn't known is looked through whole
        let hashed = data.hash_type == Some(MultihashFunc::Murmur3_x64_64.into());
        let Some(prefix) = data.fanout.filter(|_| hashed).map(|fanout| hamt::prefix(fanout, depth, name)).transpose()?.flatten() else {
            return Ok(list(src, dir)?.into_iter().find(|entry| entry.name == name).map(|entry| (entry.cid, entry.size)));
        };
        // A bucket holds one entry, or the shard its entries are in
        let Some(((cid, entry), size)) = named.find(|((_, entry), _)| entry.starts_with(prefix.as_bytes())) else {
            return Ok(None);
        };
        match entry.get(prefix.len()..).unwrap_or_default() {
            [] => (at, depth) = (cid, depth.saturating_add(1)),
            entry => return Ok((entry == name).then_some((cid, size))),
        }
    }
}

/// The links which aren't to raw blocks.
fn structure(links: &[(Link, Vec<u8>)]) -> Vec<Link> {
    links.iter().filter(|(cid, _)| cid.codec() != RAW_CODEC).map(|(cid, _)| cid.clone()).collect()
}

fn list_shard(src: &impl Fetch, data: &DataBuf, links: Vec<(Link, Vec<u8>)>, sizes: Vec<Option<u64>>, entries: &mut Vec<Listed>, depth: usize) -> io::Result<()> {
    let fanout = data.fanout
        .filter(|f| f.is_power_of_two() && (2..=1024).contains(f))
        .ok_or_else(|| invalid("HAMT shard with an invalid fanout"))?;
    let pad = format!("{:X}", fanout.saturating_sub(1)).len();
    let depth = deeper(depth)?;
    src.prefetch(&structure(&links));
    for ((cid, name), size) in links.into_iter().zip(sizes) {
        let (prefix, entry) = name.split_at_checked(pad)
            .ok_or_else(|| invalid("HAMT link name shorter than its prefix"))?;
        if !prefix.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid("HAMT link name without a hex prefix"));
        }
        if entry.is_empty() {
            match load(src, &cid)? {
                Node::Pb { data, links, sizes } if data.data_type == DataType::HAMTShard => list_shard(src, &data, links, sizes, entries, depth)?,
                _ => return Err(invalid(format!("{cid}: child shard isn't a HAMT shard"))),
            }
        } else if entry_name(entry).is_ok() {
            entries.push(Listed { name: entry.to_vec(), cid, size });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::block::Block;
    use crate::cid::{AnyCid, CidVersion, Cidv1Spec};
    use crate::dag::{BalancedLayout, DynamicDirectory};
    use crate::hamt::Hamt;
    use crate::import::Importer;
    use crate::store::{Db, Catalog};
    use crate::testutil::Scratch;
    use crate::unixfs;

    fn router() -> Catalog {
        Catalog::standard(Db::memory().expect("db")).expect("router")
    }

    /// Small chunks, links and shards so little data makes deep DAGs.
    fn importer() -> Importer {
        Importer {
            chunk_size: 64,
            layout: BalancedLayout { width: 3 },
            directory: DynamicDirectory { threshold: 400, hamt: Hamt { fanout: 8 } },
            hidden: true,
            rules: None,
            preserve: true,
            programs: crate::import::Programs::default(),
        }
    }

    fn add(router: &mut Catalog, path: &Path) -> Link {
        let root = importer().add_path(path, router, &mut |_, _| {}).expect("import").expect("root");
        AnyCid::V1(root.cid)
    }

    fn put(router: &Catalog, block: &Block) -> Link {
        router.put_block(block, CidVersion::V1).expect("put");
        AnyCid::V1(block.cid().clone())
    }

    /// Every kind of entry.
    fn tree(dir: &Path) -> PathBuf {
        let t = dir.join("t");
        let deep = t.join("a/b/c");
        let shard = t.join("shard");
        fs::create_dir_all(&deep).expect("mkdir");
        fs::create_dir_all(&shard).expect("mkdir");
        fs::create_dir_all(t.join("empty-dir")).expect("mkdir");
        fs::write(t.join("small"), "hello world").expect("write");
        fs::write(deep.join("big"), (0..20_000u32).map(|i| i.to_le_bytes()[0] ^ i.to_le_bytes()[1]).collect::<Vec<_>>()).expect("write");
        fs::write(t.join("empty"), "").expect("write");
        fs::write(t.join(".hidden"), "secret").expect("write");
        fs::write(t.join("ünïcödé 名前"), "hi").expect("write");
        std::os::unix::fs::symlink("small", t.join("link")).expect("symlink");
        std::os::unix::fs::symlink("/nonexistent/target", t.join("dangling")).expect("symlink");
        for i in 0..40 {
            fs::write(shard.join(format!("entry-{i}")), i.to_string()).expect("write");
        }
        t
    }

    /// Compare two trees: names, kinds, contents and symlink targets.
    fn assert_same_tree(a: &Path, b: &Path) {
        let (ma, mb) = (fs::symlink_metadata(a).expect("a"), fs::symlink_metadata(b).expect("b"));
        assert_eq!(ma.file_type(), mb.file_type(), "{}", b.display());
        if ma.is_symlink() {
            assert_eq!(fs::read_link(a).expect("link"), fs::read_link(b).expect("link"));
        }
        else if ma.is_file() {
            assert!(fs::read(a).expect("read") == fs::read(b).expect("read"), "{} differs", b.display());
        }
        else {
            let names = |dir: &Path| {
                let mut names: Vec<_> = fs::read_dir(dir).expect("list").map(|e| e.expect("entry").file_name()).collect();
                names.sort();
                names
            };
            let (na, nb) = (names(a), names(b));
            assert_eq!(na, nb, "{}", b.display());
            for name in na {
                assert_same_tree(&a.join(&name), &b.join(&name));
            }
        }
    }

    /// Walk a tree as a filesystem would, against the original.
    fn walk(router: &Catalog, cid: &Link, path: &Path) {
        let meta = fs::symlink_metadata(path).expect("meta");
        match stat(router, cid).expect("stat") {
            Kind::Directory(_) => {
                assert!(meta.is_dir(), "{}", path.display());
                let mut names: Vec<Vec<u8>> = fs::read_dir(path).expect("list").map(|e| e.expect("entry").file_name().as_bytes().to_vec()).collect();
                names.sort();
                let entries = list(router, cid).expect("list");
                let mut listed: Vec<Vec<u8>> = entries.iter().map(|entry| entry.name.clone()).collect();
                listed.sort();
                assert_eq!(listed, names, "{}", path.display());
                for Listed { name, cid: child, size } in entries {
                    // A raw block's size, as the directory says, is right here
                    if child.codec() == RAW_CODEC {
                        assert_eq!(size, Some(fs::metadata(path.join(OsStr::from_bytes(&name))).expect("meta").len()));
                    }
                    walk(router, &child, &path.join(OsStr::from_bytes(&name)));
                }
            },
            Kind::File(size, _) => {
                let original = fs::read(path).expect("read");
                assert_eq!(size, u64::try_from(original.len()).expect("size"), "{}", path.display());
                assert_eq!(read_at(router, cid, 0, original.len().saturating_add(10)).expect("read"), original);
                // Every window, across chunk and branch boundaries
                for offset in (0..original.len().saturating_add(3)).step_by(37) {
                    for size in [1, 63, 64, 65, 200, 1000] {
                        let want = original.get(offset..).map_or(&[][..], |rest| &rest[..size.min(rest.len())]);
                        assert_eq!(read_at(router, cid, u64::try_from(offset).expect("offset"), size).expect("read"), want, "{} at {offset}+{size}", path.display());
                    }
                }
            },
            Kind::Symlink(target) => assert_eq!(target, fs::read_link(path).expect("link").as_os_str().as_bytes()),
        }
    }

    #[test]
    fn reading_anywhere_in_a_tree() {
        let scratch = Scratch::new("export-read-at");
        let t = tree(scratch.path());
        let mut router = router();
        let root = add(&mut router, &t);
        walk(&router, &root, &t);
        // Other codecs read as their bytes
        let block = Block::hash(Cidv1Spec::new(crate::cid::DAG_CBOR_CODEC, crate::multihash::MultihashFunc::Sha2_256), b"\xa0".as_slice().into());
        let cid = put(&router, &block);
        assert_eq!(stat(&router, &cid).expect("stat"), Kind::File(1, Meta::default()));
        assert_eq!(read_at(&router, &cid, 0, 10).expect("read"), b"\xa0");
    }

    /// A source that notes what's prefetched and what's fetched.
    struct Recording<'a> {
        router: &'a Catalog,
        prefetched: std::cell::RefCell<Vec<Link>>,
        fetched: std::cell::RefCell<Vec<Link>>,
    }

    impl Fetch for Recording<'_> {
        fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
            self.fetched.borrow_mut().push(cid.clone());
            self.router.fetch(cid)
        }

        fn prefetch(&self, cids: &[Link]) {
            self.prefetched.borrow_mut().extend_from_slice(cids);
        }
    }

    impl Recording<'_> {
        /// What was fetched without being prefetched first, but the
        /// first, and what was prefetched but never fetched.
        fn surprises(&self) -> (Vec<Link>, Vec<Link>) {
            let (prefetched, fetched) = (self.prefetched.take(), self.fetched.take());
            let unasked = fetched.iter().skip(1).filter(|cid| !prefetched.contains(cid)).cloned().collect();
            let wasted = prefetched.iter().filter(|cid| !fetched.contains(cid)).cloned().collect();
            (unasked, wasted)
        }
    }

    #[test]
    fn reads_and_listings_say_what_theyll_fetch_first() {
        let scratch = Scratch::new("export-prefetch");
        let t = tree(scratch.path());
        let mut router = router();
        let root = add(&mut router, &t);
        let src = Recording { router: &router, prefetched: std::cell::RefCell::default(), fetched: std::cell::RefCell::default() };
        let lookup = |dir: &Link, name: &str| list(&router, dir).expect("list").into_iter().find(|entry| entry.name == name.as_bytes()).expect("entry").cid;
        let big = lookup(&lookup(&lookup(&lookup(&root, "a"), "b"), "c"), "big");
        let original = fs::read(t.join("a/b/c/big")).expect("read");
        for (offset, size) in [(0, 10), (1000, 200), (5000, 64), (19_990, 100), (0, 30_000)] {
            let got = read_at(&src, &big, offset, size).expect("read");
            assert_eq!(got, original.get(usize::try_from(offset).expect("offset")..).map(|rest| &rest[..size.min(rest.len())]).expect("in range"));
            // Only the root's fetched unannounced, and only what's read is announced
            let (unasked, wasted) = src.surprises();
            assert!(unasked.is_empty(), "{offset}+{size}: {unasked:?}");
            assert!(wasted.is_empty(), "{offset}+{size}: {wasted:?}");
        }
        // A directory's, and a sharded one's, entries are announced together
        for dir in [root.clone(), lookup(&root, "shard")] {
            let entries = list(&src, &dir).expect("list");
            let prefetched = src.prefetched.take();
            // All but raw blocks, files whose sizes the directory says
            assert!(entries.iter().all(|entry| prefetched.contains(&entry.cid) == (entry.cid.codec() != RAW_CODEC)));
            src.fetched.take();
        }
    }

    /// What's written out is what was imported: each file's mode and
    /// mtime too, but setuid, which what's fetched has no say in.
    #[test]
    fn get_round_trips() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let scratch = Scratch::new("export-get");
        let t = tree(scratch.path());
        fs::set_permissions(t.join("small"), fs::Permissions::from_mode(0o4750)).expect("chmod");
        let mut router = router();
        let root = add(&mut router, &t);
        let out = scratch.path().join("out");
        get(&router, &root, &out).expect("get");
        assert_same_tree(&t, &out);
        let meta = |path: &Path| fs::metadata(path).map(|meta| (meta.mode() & 0o7777, meta.mtime(), meta.mtime_nsec())).expect("meta");
        for file in ["empty", "a/b/c/big"] {
            assert_eq!(meta(&out.join(file)), meta(&t.join(file)), "{file}");
        }
        let (mode, ..) = meta(&out.join("small"));
        assert_eq!(mode, 0o750);
    }

    #[test]
    fn cat_files() {
        let scratch = Scratch::new("export-cat");
        let t = tree(scratch.path());
        let mut router = router();
        for file in ["small", "empty", "a/b/c/big"] {
            let cid = add(&mut router, &t.join(file));
            let mut out = Vec::new();
            cat(&router, &cid, &mut out).expect(file);
            assert!(out == fs::read(t.join(file)).expect("read"), "{file}");
        }

        let dir = add(&mut router, &t);
        let err = cat(&router, &dir, &mut Vec::new()).expect_err("a directory");
        assert_eq!(err.kind(), io::ErrorKind::IsADirectory);
        let link = add(&mut router, &t.join("link"));
        assert!(cat(&router, &link, &mut Vec::new()).is_err());
    }

    #[test]
    fn refuses_unsafe_names() {
        let scratch = Scratch::new("export-unsafe");
        let router = router();
        let file = Block::hash(Cidv1Spec::default(), b"gotcha".to_vec().into_boxed_slice());
        put(&router, &file);

        for name in [&b"../escaped"[..], b"a/b", b".", b"..", b"", b"nul\0"] {
            let link = unixfs::Link { hash: file.cid(), name, tsize: 6 };
            let dir = put(&router, &unixfs::node_block(&[link], &unixfs::Data::directory()));
            let out = scratch.path().join("out");
            let err = get(&router, &dir, &out).expect_err("unsafe name");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{:?}", String::from_utf8_lossy(name));
            let _ = fs::remove_dir_all(&out);
        }
        // HAMT entry names too, after their prefix
        let link = unixfs::Link { hash: file.cid(), name: b"0../escaped", tsize: 6 };
        let shard = put(&router, &unixfs::node_block(&[link], &unixfs::Data::hamt_shard(&[1], 0x22, 8)));
        assert!(get(&router, &shard, &scratch.path().join("shard")).is_err());

        assert!(!scratch.path().join("escaped").exists());
    }

    /// A directory imported with its mtime is written out with it, once
    /// all that's in it is, whether it's sharded or not.
    #[test]
    fn a_directorys_mtime_is_kept_and_written_out() {
        let scratch = Scratch::new("export-dir-times");
        let tree = scratch.path().join("t");
        for i in 0..40 {
            fs::create_dir_all(tree.join("many")).expect("mkdir");
            fs::write(tree.join(format!("many/{i}")), b"x").expect("write");
        }
        let old = |seconds| std::time::UNIX_EPOCH + std::time::Duration::new(seconds, 7);
        let touch = |path: &Path, at| File::open(path).expect("open").set_times(fs::FileTimes::new().set_modified(at)).expect("times");
        touch(&tree.join("many"), old(1_600_000_000));
        touch(&tree, old(1_700_000_000));
        let mut router = router();
        for threshold in [400, usize::MAX] {
            let importer = Importer { preserve: true, directory: DynamicDirectory { threshold, hamt: Hamt { fanout: 8 } }, ..Importer::default() };
            let cid = AnyCid::V1(importer.add_path(&tree, &mut router, &mut |_, _| {}).expect("import").expect("root").cid);
            let dest = scratch.path().join(format!("out-{threshold}"));
            get(&router, &cid, &dest).expect("get");
            let modified = |path: &Path| fs::metadata(path).expect("meta").modified().expect("mtime");
            assert_eq!((modified(&dest), modified(&dest.join("many"))), (old(1_700_000_000), old(1_600_000_000)));
        }
    }

    #[test]
    fn missing_blocks_and_existing_destinations() {
        let scratch = Scratch::new("export-missing");
        let router = router();
        let absent = Block::hash(Cidv1Spec::default(), b"never stored".to_vec().into_boxed_slice());
        let link = unixfs::Link { hash: absent.cid(), name: b"absent", tsize: 12 };
        let dir = put(&router, &unixfs::node_block(&[link], &unixfs::Data::directory()));
        let err = get(&router, &dir, &scratch.path().join("out")).expect_err("missing block");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let file = put(&router, &Block::hash(Cidv1Spec::default(), b"hi".to_vec().into_boxed_slice()));
        fs::write(scratch.path().join("taken"), "mine").expect("write");
        assert!(get(&router, &file, &scratch.path().join("taken")).is_err());
        assert_eq!(fs::read(scratch.path().join("taken")).expect("read"), b"mine");
    }

    /// A one-chunk file's whole CID is its leaf's, so with the leaf gone
    /// and said to be the same as its layout, reading it isn't swapped for
    /// the layout over and over, which named the leaf again: it's missing.
    #[test]
    fn a_one_chunk_files_missing_leaf_is_missing_not_too_deep() {
        let scratch = Scratch::new("export-one-chunk");
        let tree = scratch.path().join("t");
        fs::create_dir_all(&tree).expect("mkdir");
        fs::write(tree.join("small.svg"), b"a file of one chunk").expect("write");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let importer = Importer { preserve: true, hidden: true, ..Importer::default() };
        let dir = AnyCid::V1(importer.add_path(&tree, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let layout = list(&catalog, &dir).expect("list").into_iter().next().expect("the file").cid;
        let leaf = Block::hash(Cidv1Spec::default(), b"a file of one chunk".to_vec().into_boxed_slice());
        let leaf = AnyCid::V1(leaf.cid().clone());
        assert_ne!(layout, leaf, "a layout of its own, for its mode and mtime");
        catalog.say_same(&[layout.clone(), leaf.clone()], Some(crate::same::UNIXFS)).expect("same");
        assert_eq!(catalog.lose(leaf.multihash()).expect("lose"), 1);
        assert_eq!(Fetch::same_file(&catalog, &leaf).expect("same"), Some(layout.clone()));
        for read in [&leaf, &layout] {
            let err = cat(&catalog, read, &mut Vec::new()).expect_err("missing");
            assert_eq!(err.kind(), io::ErrorKind::NotFound, "{read}: {err}");
        }
        let err = get(&catalog, &dir, &scratch.path().join("out")).expect_err("missing");
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
    }
}
