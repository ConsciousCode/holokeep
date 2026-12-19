//! Views: blocks read as something more than what their codec says.
//!
//! A codec decodes one block into a value of the data model. What that
//! means may take more: a UnixFS file is bytes spread over a tree of
//! blocks, and a sharded directory is one map kept in many. A *lens* says
//! how to read them (an ADL, an advanced data layout, as IPLD calls it),
//! and what it makes of a block is a `Node`, which looks like any other
//! value, as go-unixfsnode's do:
//!
//! - `data`: each codec's own data model, dag-pb's included.
//! - `unixfs`: a file is bytes, a directory a map of names to links, and a
//!   symlink its target, as text.
//!
//! A node gets what it's asked for, and no more: some bytes of a file are
//! had without the rest, and one name in a sharded directory without its
//! other shards. A lens gets blocks by CID from a `Fetch` and knows
//! nothing else of where they are, so one whose code comes from the soup
//! could be given the same and no more. As blocks never change, a read
//! that fails for a missing block can be made again once it's here, with
//! nothing kept from the first.

use std::io::{self, Write};

use crate::cid::{BaseCid as _, DAG_PB_CODEC, RAW_CODEC};
use crate::export::{self, Fetch, Kind};
use crate::model::{self, Ipld, Link};

/// The name of the lens which reads UnixFS.
pub const UNIXFS: &str = "unixfs";

/// The name people give no lens at all: each codec's data model.
pub const DATA: &str = "data";

/// How much of some bytes is had at a time, to write them all out.
const PIECE: usize = 1 << 20;

/// How blocks are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lens {
    /// Each codec's own data model.
    Data,
    /// What the UnixFS ADL reads of dag-pb and raw blocks.
    Unixfs,
}

/// What a block is, read through a lens.
pub enum Node<'a> {
    /// A value that's all here.
    Value(Ipld),
    /// Bytes, had as they're asked for.
    Bytes(Box<dyn Bytes + 'a>),
    /// A map, looked up as it's asked of.
    Map(Box<dyn Map + 'a>),
}

/// Bytes which may be many blocks'.
pub trait Bytes {
    /// How many there are.
    fn size(&self) -> io::Result<u64>;

    /// Up to `size` of them from `offset`; fewer only at their end.
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>>;

    /// Write them all out.
    fn write_to(&self, out: &mut dyn Write) -> io::Result<()> {
        let mut offset = 0;
        loop {
            let piece = self.read_at(offset, PIECE)?;
            if piece.is_empty() {
                return Ok(());
            }
            out.write_all(&piece)?;
            offset = offset.saturating_add(crate::dag::len64(&piece));
        }
    }
}

/// A map which may be many blocks'. Its keys are bytes, as names in a
/// directory needn't be text.
pub trait Map {
    /// What a key says.
    fn get(&self, key: &[u8]) -> io::Result<Option<Ipld>>;

    /// All of it, in the order it's kept in.
    fn entries(&self) -> io::Result<Vec<(Vec<u8>, Ipld)>>;
}

impl Lens {
    /// The lens a claim names, none being the data model's.
    pub fn named(name: Option<&str>) -> Option<Self> {
        match name {
            None | Some(DATA) => Some(Self::Data),
            Some(UNIXFS) => Some(Self::Unixfs),
            Some(_) => None,
        }
    }

    /// Whether it has a reading of blocks of this codec.
    pub const fn reads(self, codec: u64) -> bool {
        match self {
            Self::Data => model::decodes(codec),
            Self::Unixfs => matches!(codec, RAW_CODEC | DAG_PB_CODEC),
        }
    }

    /// What a block is, read through this.
    pub fn read<'a, S: Fetch>(self, src: &'a S, cid: &Link) -> io::Result<Node<'a>> {
        if !self.reads(cid.codec()) {
            return Err(invalid(format!("{cid}: codec 0x{:x} can't be read as {}", cid.codec(), self.name())));
        }
        match self {
            Self::Data => model::decode(cid.codec(), &src.fetch(cid)?).map(Node::Value).map_err(|e| invalid(format!("{cid}: {e}"))),
            Self::Unixfs => Ok(match export::stat(src, cid)? {
                Kind::File(size, _) => Node::Bytes(Box::new(File { src, cid: cid.clone(), size })),
                Kind::Directory(_) => Node::Map(Box::new(Directory { src, cid: cid.clone() })),
                Kind::Symlink(to) => Node::Value(Ipld::String(String::from_utf8(to).map_err(|_| invalid(format!("{cid}: a symlink to what isn't text")))?)),
            }),
        }
    }

    /// What's at a path from a block: names in maps and places in lists,
    /// with `/` between them, each link on the way followed, and one at its
    /// end too. What this has no reading of on the way, as a dag-cbor
    /// block in a directory, is read by its codec.
    pub fn walk<'a, S: Fetch>(self, src: &'a S, root: &Link, path: &[u8]) -> io::Result<Node<'a>> {
        let follow = |cid: &Link| if self.reads(cid.codec()) { self } else { Self::Data }.read(src, cid);
        let mut node = follow(root)?;
        let mut gone = Vec::new();
        for name in path.split(|&byte| byte == b'/').filter(|name| !name.is_empty()) {
            let within = String::from_utf8_lossy(&gone).into_owned();
            gone.push(b'/');
            gone.extend_from_slice(name);
            let found = match node {
                Node::Map(map) => map.get(name)?,
                Node::Value(value) => step(value, name),
                Node::Bytes(_) => None,
            };
            let found = found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("nothing named {:?} in {root}{within}", String::from_utf8_lossy(name))))?;
            node = match found {
                Ipld::Link(link) => follow(&link)?,
                value => Node::Value(value),
            };
        }
        Ok(node)
    }

    /// Its name, as people see it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Data => DATA,
            Self::Unixfs => UNIXFS,
        }
    }
}

/// What a name, or a place in a list, is in a value.
fn step(value: Ipld, name: &[u8]) -> Option<Ipld> {
    let name = std::str::from_utf8(name).ok()?;
    match value {
        Ipld::Map(mut map) => map.remove(name),
        Ipld::List(list) => list.into_iter().nth(name.parse().ok()?),
        _ => None,
    }
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// A UnixFS file.
struct File<'a, S> {
    src: &'a S,
    cid: Link,
    size: u64,
}

impl<S: Fetch> Bytes for File<'_, S> {
    fn size(&self) -> io::Result<u64> { Ok(self.size) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        export::read_at(self.src, &self.cid, offset, size)
    }

    /// In one walk of its blocks, rather than one from its root a piece.
    fn write_to(&self, mut out: &mut dyn Write) -> io::Result<()> {
        export::cat(self.src, &self.cid, &mut out)
    }
}

/// A UnixFS directory, however it's kept.
struct Directory<'a, S> {
    src: &'a S,
    cid: Link,
}

impl<S: Fetch> Map for Directory<'_, S> {
    fn get(&self, key: &[u8]) -> io::Result<Option<Ipld>> {
        Ok(self.src.entry(&self.cid, key)?.map(|(cid, _)| Ipld::Link(cid)))
    }

    fn entries(&self) -> io::Result<Vec<(Vec<u8>, Ipld)>> {
        Ok(export::list(self.src, &self.cid)?.into_iter().map(|entry| (entry.name, Ipld::Link(entry.cid))).collect())
    }
}

pub mod zip;

/// A view of what's inside a file's bytes, such as a zip's members: what
/// `name@zip` asks for by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inside {
    Zip,
}

impl Inside {
    /// Every one there is.
    pub const ALL: [Self; 1] = [Self::Zip];

    /// The one with this name.
    pub fn named(name: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|inside| inside.name().as_bytes() == name)
    }

    /// Its name, as people write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Zip => "zip",
        }
    }

    /// Whether it can open some bytes.
    pub fn opens(self, src: &dyn Bytes) -> io::Result<bool> {
        match self {
            Self::Zip => Ok(zip::Archive::open(src)?.is_some()),
        }
    }

    /// What files it reads begin with, any of these. It's only what it's
    /// suggested for: asked for by name, it tries whatever it's given.
    pub const fn begins(self) -> &'static [&'static [u8]] {
        match self {
            Self::Zip => &zip::BEGINS,
        }
    }

    /// Those suggested for some bytes, by how they begin.
    pub fn suggested(src: &dyn Bytes) -> io::Result<Vec<Self>> {
        let most = Self::ALL.iter().flat_map(|inside| inside.begins()).map(|begins| begins.len()).max().unwrap_or_default();
        let start = src.read_at(0, most)?;
        Ok(Self::ALL.into_iter().filter(|inside| inside.begins().iter().any(|begins| start.starts_with(begins))).collect())
    }
}

/// What a symlink that's a view of something is of, and the view's name:
/// `/cid/<cid>@<view>`, of those contents, or `/anchors/<anchor>@<view>`,
/// of whatever the anchor is.
///
/// The name's whatever it says, known here or not, as what it's of is kept
/// and copied by machines whose `hk` is older than the view.
pub fn linked(target: &[u8]) -> Option<(Link, &[u8])> {
    let (named, anchor) = match target.strip_prefix(b"/cid/") {
        Some(named) => (named, false),
        None => (target.strip_prefix(b"/anchors/")?, true),
    };
    let at = named.iter().position(|&byte| byte == b'@')?;
    let (of, view) = named.split_at_checked(at)?;
    let view = view.strip_prefix(b"@")?;
    if view.is_empty() || view.contains(&b'/') || view.contains(&b'@') {
        return None;
    }
    let of: Link = std::str::from_utf8(of).ok()?.parse().ok()?;
    (crate::claim::is_anchor(&of) == anchor).then_some((of, view))
}

/// The target of a symlink that's a view of something, as `linked` reads.
pub fn target(of: &Link, inside: Inside) -> String {
    let top = if crate::claim::is_anchor(of) { "anchors" } else { "cid" };
    format!("/{top}/{of}@{}", inside.name())
}

#[cfg(test)]
mod tests;
