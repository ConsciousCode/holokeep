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
use std::sync::Arc;

use crate::cid::{BaseCid as _, DAG_PB_CODEC, RAW_CODEC};
use crate::export::{self, Fetch, Kind};
use crate::model::{self, Ipld, Link};
use crate::unixfs::Meta;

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

impl<T: Bytes + ?Sized> Bytes for &T {
    fn size(&self) -> io::Result<u64> { (**self).size() }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> { (**self).read_at(offset, size) }
    fn write_to(&self, out: &mut dyn Write) -> io::Result<()> { (**self).write_to(out) }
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

pub mod gzip;
mod inflate;
mod pieces;
pub mod tar;
pub mod through;
mod tree;
pub mod wasm;
pub mod zip;

pub use pieces::Reading;
pub use tree::{Found, Tree};

/// A view of what's inside a file's bytes, such as a zip's members: what
/// `name@zip` asks for by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inside {
    Zip,
    Tar,
    Gzip,
    /// One that's a program in the soup.
    Wasm(Arc<wasm::Program>),
}

/// What a view finds in some bytes.
pub enum Opened {
    /// Files and directories.
    Tree(Tree),
    /// One file, what's said of it, and how it's read.
    File(Meta, Way),
}

/// How a file in a view can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Only from its start on, so what's read is kept to go back by.
    InOrder,
    /// From anywhere in it.
    Anywhere,
}

impl Inside {
    /// Every one built in.
    pub const ALL: [Self; 3] = [Self::Zip, Self::Tar, Self::Gzip];

    /// The one built in with this name.
    pub fn named(name: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|inside| inside.name().as_bytes() == name)
    }

    /// Its name, as a link says it: a program's is its CID.
    pub fn name(&self) -> &str {
        match self {
            Self::Zip => "zip",
            Self::Tar => "tar",
            Self::Gzip => "gzip",
            Self::Wasm(program) => program.name(),
        }
    }

    /// Whether what it finds is one file, rather than a directory of them.
    pub fn is_file(&self) -> bool {
        match self {
            Self::Zip | Self::Tar => false,
            Self::Gzip => true,
            Self::Wasm(program) => program.is_file(),
        }
    }

    /// The view some bytes are gone through before this one: gzip, for a
    /// tar that's gzipped, as nearly all are, and as `tar` itself does.
    pub fn first(&self, src: &dyn Bytes) -> io::Result<Option<Self>> {
        Ok(if *self == Self::Tar && Self::Gzip.begun(src)? { Some(Self::Gzip) } else { None })
    }

    /// What it finds in some bytes, or none if they aren't what it reads.
    pub fn open(&self, src: &dyn Bytes) -> io::Result<Option<Opened>> {
        Ok(match self {
            Self::Zip => zip::open(src)?.map(Opened::Tree),
            Self::Tar => tar::open(src)?.map(Opened::Tree),
            Self::Gzip => gzip::open(src)?.map(|meta| Opened::File(meta, Way::InOrder)),
            Self::Wasm(program) => program.open(src)?,
        })
    }

    /// What files it reads have in them, any of these, and where. It's only
    /// what it's suggested for: asked for by name, it tries whatever it's
    /// given.
    fn begins(&self) -> Vec<(usize, &[u8])> {
        match self {
            Self::Zip => zip::BEGINS.to_vec(),
            Self::Tar => tar::BEGINS.to_vec(),
            Self::Gzip => gzip::BEGINS.to_vec(),
            Self::Wasm(program) => program.begins().iter().map(|(at, begins)| (*at, begins.as_slice())).collect(),
        }
    }

    /// What's in some bytes it's opened, if that's one file, read this way.
    pub fn contents<'a>(&self, src: Box<dyn Bytes + 'a>, way: Way, reading: Arc<Reading>) -> Box<dyn Bytes + 'a> {
        match self {
            Self::Wasm(program) => Box::new(wasm::Contents { src, of: wasm::Asked::file(program, way), reading }),
            _ => Box::new(gunzipped(src, reading)),
        }
    }

    /// Whether some bytes begin as what it reads does.
    fn begun(&self, src: &dyn Bytes) -> io::Result<bool> {
        let most = self.begins().iter().map(|(at, begins)| at.saturating_add(begins.len())).max().unwrap_or_default();
        let start = src.read_at(0, most)?;
        Ok(self.begins().into_iter().any(|(at, begins)| start.get(at..).is_some_and(|start| start.starts_with(begins))))
    }

    /// Which of some programs gives what's in some bytes, for a tar that's
    /// packed some way that isn't built in.
    fn unpacks<'a>(among: impl IntoIterator<Item = &'a Self>, src: &dyn Bytes) -> io::Result<Option<&'a Self>> {
        for inside in among {
            if matches!(inside, Self::Wasm(_)) && inside.is_file() && inside.begun(src)? {
                return Ok(Some(inside));
            }
        }
        Ok(None)
    }

    /// Whether what's in some bytes, gone through another view, begins as
    /// what it reads does. What can't be gone through doesn't.
    fn begun_in(&self, through: &Self, src: &dyn Bytes) -> io::Result<bool> {
        let begun = match through.open(src) {
            Ok(Some(Opened::File(_, way))) => self.begun(&*through.contents(Box::new(src), way, Arc::default())),
            opened => opened.map(|_| false),
        };
        match begun {
            Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(false),
            begun => begun,
        }
    }

    /// The names of those suggested for some bytes, by how they begin, of
    /// these.
    pub fn suggested(among: &[(String, Self)], src: &dyn Bytes) -> io::Result<Vec<String>> {
        let mut suggested = Vec::new();
        for (name, inside) in among {
            let first = inside.first(src)?;
            let through = match &first {
                None if *inside == Self::Tar => Self::unpacks(among.iter().map(|(_, inside)| inside), src)?,
                first => first.as_ref(),
            };
            let begun = match through {
                Some(through) => inside.begun_in(through, src)?,
                None => inside.begun(src)?,
            };
            if begun {
                suggested.push(name.clone());
            }
        }
        Ok(suggested)
    }
}

/// What's in some gzip, as bytes.
pub fn gunzipped<'a>(src: Box<dyn Bytes + 'a>, reading: Arc<Reading>) -> impl Bytes + 'a {
    gzip::Contents { src, reading }
}

/// Exactly this many bytes.
fn exactly(src: &dyn Bytes, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    let read = src.read_at(offset, len)?;
    if read.len() == len { Ok(read) } else { Err(invalid("an archive cut short".to_owned())) }
}

/// Little-endian fields, taken one after another.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u16(&mut self) -> Option<u16> { self.array().map(u16::from_le_bytes) }
    fn u32(&mut self) -> Option<u32> { self.array().map(u32::from_le_bytes) }
    fn u64(&mut self) -> Option<u64> { self.array().map(u64::from_le_bytes) }
}

/// What a symlink that's a view of something is of, and the view's name:
/// `/cid/<cid>@<view>`, of those contents, or `/anchors/<anchor>@<view>`,
/// of whatever the anchor is.
///
/// Before that may be others gone through to it, as in
/// `/cid/<cid>@<program>@tar` (since 0.18.0).
///
/// A name's whatever it says, known here or not, as what it's of is kept
/// and copied by machines whose `hk` is older than the view.
pub fn linked(target: &[u8]) -> Option<(Link, Vec<&[u8]>)> {
    let (named, anchor) = match target.strip_prefix(b"/cid/") {
        Some(named) => (named, false),
        None => (target.strip_prefix(b"/anchors/")?, true),
    };
    let mut parts = named.split(|&byte| byte == b'@');
    let of: Link = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
    let views: Vec<&[u8]> = parts.collect();
    if views.is_empty() || views.iter().any(|view| view.is_empty() || view.contains(&b'/')) {
        return None;
    }
    (crate::claim::is_anchor(&of) == anchor).then_some((of, views))
}

/// What a symlink's target needs to be shown, if it's a view of something:
/// what it's of, and those of its views that are programs.
pub fn needs(target: &[u8]) -> Vec<Link> {
    linked(target).map(|(of, views)| std::iter::once(of).chain(views.into_iter().filter_map(program)).collect()).unwrap_or_default()
}

/// The program a view's name is the CID of, if it's one rather than a name.
pub fn program(view: &[u8]) -> Option<Link> {
    std::str::from_utf8(view).ok()?.parse::<Link>().ok().filter(|cid| !crate::claim::is_anchor(cid))
}

/// The target of a symlink that's a view of something, through these in
/// order, as `linked` reads.
pub fn target<'a>(of: &Link, views: impl IntoIterator<Item = &'a Inside>) -> String {
    let top = if crate::claim::is_anchor(of) { "anchors" } else { "cid" };
    views.into_iter().fold(format!("/{top}/{of}"), |target, view| target + "@" + view.name())
}

#[cfg(test)]
mod tests;
