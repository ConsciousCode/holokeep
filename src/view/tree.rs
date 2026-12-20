//! The files and directories an archive holds, by path.
//!
//! An archive may be anyone's: a name that would lead out of it is left
//! out, and how many it may have is bounded.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use super::pieces::Reading;
use super::{Bytes, exactly, invalid, wasm, zip};
use crate::unixfs::Meta;

/// The most names an archive may have, directories included.
const NAMES_MOST: usize = 1 << 20;

/// The longest path, as Linux has it; longer ones are left out.
const PATH_MOST: usize = 4096;

/// What's in an archive.
#[derive(Debug)]
pub struct Tree {
    /// The top, then what's under it, each by its place here.
    nodes: Vec<Node>,
}

impl Default for Tree {
    fn default() -> Self { Self { nodes: vec![Node::default()] } }
}

/// A name in an archive.
#[derive(Debug, Default)]
struct Node {
    under: BTreeMap<Vec<u8>, usize>,
    member: Option<Member>,
}

/// What an archive says of one of its members.
#[derive(Debug, Clone)]
pub struct Member {
    pub size: u64,
    pub meta: Meta,
    pub symlink: bool,
    pub(super) dir: bool,
    pub(super) kept: Kept,
}

/// Where a member's bytes are.
#[derive(Debug, Clone)]
pub(super) enum Kept {
    Zip(zip::Packed),
    /// As they are, from here in the archive's.
    At(u64),
    /// Here, as a symlink's target in a tar's header is.
    Here(Arc<[u8]>),
    /// As a WASM view gives them.
    Ran(wasm::Asked),
    /// In a way that can't be read yet: which.
    Unread(&'static str),
}

/// What's at a path of an archive.
pub enum Found<'a> {
    /// A directory, with what the archive says of it, if it does.
    Directory(Option<&'a Member>),
    File(&'a Member),
}

impl Tree {
    /// Put a member at a path. Of two, it's the later, as unpacking would
    /// leave it; what has names under it is a directory whatever it says.
    pub(super) fn put(&mut self, path: &[&[u8]], member: Member) -> io::Result<()> {
        let mut at = 0_usize;
        for name in path {
            let next = self.nodes.len();
            let node = self.nodes.get_mut(at).ok_or_else(|| invalid("an archive out of order".to_owned()))?;
            at = match node.under.get(*name) {
                Some(&there) => there,
                None if next >= NAMES_MOST => return Err(invalid(format!("an archive of over {NAMES_MOST} names"))),
                None => {
                    node.under.insert(name.to_vec(), next);
                    self.nodes.push(Node::default());
                    next
                },
            };
        }
        if let Some(node) = self.nodes.get_mut(at) {
            node.member = Some(member);
        }
        Ok(())
    }

    fn node(&self, path: &[u8]) -> Option<&Node> {
        let mut node = self.nodes.first()?;
        for name in path.split(|&byte| byte == b'/').filter(|name| !name.is_empty()) {
            node = self.nodes.get(*node.under.get(name)?)?;
        }
        Some(node)
    }

    /// What's at a path, the top being an empty one.
    pub fn at(&self, path: &[u8]) -> Option<Found<'_>> {
        self.node(path).map(Node::found)
    }

    /// What's in the directory at a path, by name.
    pub fn list(&self, path: &[u8]) -> Vec<(&[u8], Found<'_>)> {
        let Some(node) = self.node(path) else {
            return Vec::new();
        };
        node.under.iter().filter_map(|(name, &at)| Some((name.as_slice(), self.nodes.get(at)?.found()))).collect()
    }

    /// How many names it has, which is about how much memory it takes.
    pub const fn names(&self) -> usize {
        self.nodes.len()
    }
}

impl Node {
    fn found(&self) -> Found<'_> {
        match &self.member {
            Some(member) if !member.dir && self.under.is_empty() => Found::File(member),
            member => Found::Directory(member.as_ref()),
        }
    }
}

/// The names of a member's path, if it has any and they all stay in the
/// archive.
pub(super) fn path(name: &[u8]) -> Option<Vec<&[u8]>> {
    if name.len() > PATH_MOST || name.contains(&0) {
        return None;
    }
    let names: Vec<&[u8]> = name.split(|&byte| byte == b'/').filter(|name| !name.is_empty() && *name != b".").collect();
    let stays = names.iter().all(|name| *name != b".." && name.len() <= 255);
    (stays && !names.is_empty()).then_some(names)
}

impl Member {
    /// Its bytes, from those of its archive.
    pub fn open<'a>(&self, src: Box<dyn Bytes + 'a>, reading: Arc<Reading>) -> Box<dyn Bytes + 'a> {
        match &self.kept {
            Kept::Zip(at) => Box::new(zip::Contents { src, size: self.size, at: at.clone(), reading }),
            Kept::Ran(of) => Box::new(wasm::Contents { src, of: of.clone(), reading }),
            kept => Box::new(Plain { src, size: self.size, kept: kept.clone() }),
        }
    }
}

/// The bytes of a member that isn't packed.
struct Plain<'a> {
    src: Box<dyn Bytes + 'a>,
    size: u64,
    kept: Kept,
}

impl Bytes for Plain<'_> {
    fn size(&self) -> io::Result<u64> { Ok(self.size) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let left = usize::try_from(self.size.saturating_sub(offset)).unwrap_or(usize::MAX).min(size);
        match &self.kept {
            _ if left == 0 => Ok(Vec::new()),
            Kept::At(at) => exactly(&*self.src, at.saturating_add(offset), left),
            Kept::Here(data) => Ok(data.iter().copied().skip(usize::try_from(offset).unwrap_or(usize::MAX)).take(left).collect()),
            Kept::Unread(why) => Err(io::Error::new(io::ErrorKind::Unsupported, format!("{why}, which can't be read yet"))),
            Kept::Zip(_) | Kept::Ran(_) => Err(invalid("a packed member read as one that isn't".to_owned())),
        }
    }
}
