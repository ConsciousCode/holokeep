//! `hk mount`: the soup as a filesystem, over FUSE.
//!
//! ```text
//! <name>/…            what the account's root anchor is: its names
//! cid/<cid>/…         whatever's at a CID; looked up by name, not listed
//! anchors/<anchor>/…  what each anchor is now, and writable
//! tags/<tag>/<cid>/…  what's tagged so
//! ```
//!
//! The top is the account's root anchor (`Catalog::root_anchor`), beside
//! `cid`, `anchors` and `tags`, which hide whatever the root names so.
//! It's an anchor like any other, a directory written to as one, but a
//! directory made at the top is a new anchor, the root naming it with a
//! symlink to `/anchors/<anchor>`: so each name there is versioned on its
//! own, the root changing only when what it names does. A symlink to
//! `/anchors/…` anywhere is to that anchor in the mount, wherever it's
//! mounted; one made to an anchor in the mount is kept as such.
//!
//! Writing to an anchor writes to its overlay (see `store::overlay`): a
//! file opened to write is copied into the anchor's work directory, and
//! what's created, removed and renamed is done there and in the anchor's
//! marks. Once nothing of an anchor's is open to write and it's been quiet
//! a second, the overlay's imported and the anchor set to what it now is,
//! once for what an editor's save does in a burst.
//!
//! UnixFS directories are directories, files files and symlinks symlinks;
//! a block of any other codec reads as its bytes. A file's read fetches
//! only the parts of it the read is in. What isn't here is asked of the
//! running node, which fetches just those blocks from members, all of a
//! read's or a directory's entries at once, and what's
//! another account's is as good as not here, as for `hk cat`. Anchors and
//! tags are looked up again every second, so the mount follows them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use fuser::{
    CopyFileRangeFlags, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo, KernelConfig, LockOwner, MountOption, OpenFlags,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyWrite, ReplyXattr, Request, TimeOrNow,
    WriteFlags,
};

use crate::cid::{BaseCid as _, CidRef as _};
use crate::export::{self, Kind};
use crate::unixfs::Meta;
use crate::model::Link;
use crate::store::Catalog;
use crate::store::overlay;

use crate::rules;
mod filtered;
mod jobs;
mod parents;
mod seen;
mod served;
mod views;
mod write;
use write::{Committer, Filler, Handle};

/// How long the kernel may take what it's told as still so.
const TTL: Duration = Duration::from_secs(1);

/// Opens the catalog, on whichever thread the filesystem runs on, since a
/// catalog stays on the thread it's opened on.
pub type Opener = Box<dyn Fn() -> crate::store::Result<Catalog> + Send + Sync>;

/// How long the filesystem waits for another writer, as a big import, before
/// failing what it's been asked to do. Other changes wait meanwhile, though
/// not what reads; that's better than saves failing, but it's why this isn't
/// for ever.
const WRITER_WAIT: Duration = Duration::from_mins(2);

/// How many requests the filesystem takes at once. One that's fetching a
/// block, or waiting for the database, holds up only what can't go on without
/// it, unless there are this many.
const THREADS: usize = 8;

thread_local! {
    /// Each soup's catalog, as opened on this thread.
    static CATALOGS: std::cell::RefCell<HashMap<u64, std::rc::Rc<Catalog>>> = std::cell::RefCell::new(HashMap::new());
}

/// Tells soups apart, for their catalogs.
static SOUPS: AtomicU64 = AtomicU64::new(0);

/// Asks the running node to fetch blocks, just them, saying whether it
/// could ask.
pub type Fetcher = Box<dyn Fn(&[Link]) -> bool + Send + Sync>;

/// Where a directory is reached through, so that what's reached two ways
/// is two directories, as the kernel needs a directory to have one
/// parent: the inode number of the directory it's in, and its name there.
/// For a path of an anchor, where the anchor is: the directory its mount
/// point is in and the mount point's name, `(ROOT, "")` for the root
/// anchor at the top, or none for `anchors/<anchor>`.
type Via = Option<(u64, Vec<u8>)>;

/// What an inode is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Inode {
    Root,
    Cids,
    Anchors,
    Tags,
    /// Each machine that keeps a machine anchor, by name (see
    /// `crate::machine`).
    Machines,
    /// A name of `tags/`: a tag, by its name or CID, or a query of tags
    /// (see `crate::tags`).
    Tag(String),
    /// A block: a file, the same inode wherever it's reached, or a
    /// directory, one for each place it's reached.
    Node(Link, Via),
    /// A path of what an anchor is, overlay and all.
    Path(Link, PathBuf, Via),
    /// A file of `anchors/` that's no anchor, as an editor writes to save
    /// over a file anchor.
    Loose(Vec<u8>),
    /// A path of an anchor served live, by the service of this node's
    /// that serves it (see `served`), reached where the anchor is.
    Served(Link, String, PathBuf, Via),
    /// Each version a path of an anchor has had, by when it was set:
    /// what the path's name with `@@` after it names, as in `ClearCase`,
    /// looked up in the directory it's reached through.
    Versions(Link, PathBuf, Via),
    /// The directories what a name is, is in: what the name with `@^`
    /// after it names, of the block it is (see `parents`).
    Parents(Link, Via),
    /// A symlink of the mount's own, to where it says: an entry of a
    /// `name@^/`, or a CID or anchor by its short name, to it in full.
    Pointer(Vec<u8>),
    /// The views suggested for a file: what its name with `@` after it
    /// names (see `views`).
    Views(crate::view::through::Source, Via),
    /// A path in a view of a file: what its name with `@` and the view's
    /// after it names, and what's under that.
    View(crate::view::through::Source, crate::view::Inside, Vec<u8>, Via),
    /// A standing job's folder, by the job's name, beside its file in
    /// `jobs/` (see `jobs`).
    Job(String, jobs::Part, Via),
}

/// What's under a name of `tags/`, by the names it's shown with.
type Tagged = Arc<Vec<(Vec<u8>, Link)>>;

/// What's under a name of `tags/`, and when that was worked out.
type TagEntries = (std::time::Instant, Tagged);

/// What's after a name to name its versions (see `Inode::Versions`).
const VERSIONS: &[u8] = b"@@";

/// The extended attribute saying the block a path is, if it's one yet.
const XATTR_CID: &str = "user.hk.cid";
/// The extended attribute saying the anchor a directory is the top of:
/// a mount point's, or the root's at the top.
const XATTR_ANCHOR: &str = "user.hk.anchor";
/// The extended attribute of a path's tags, by name, between commas, as
/// Dolphin and Baloo keep them: of the anchor, at an anchor's top, which
/// stays it through every edit, else of the block. Set, it tags and
/// untags to make them so.
const XATTR_TAGS: &str = "user.xdg.tags";

/// What the names of extended attributes anyone may set begin with, which
/// the claims saying them leave out (`claim::Attr`).
const XATTR_USER: &str = "user.";

/// The top's inode number.
const ROOT: u64 = 1;

/// The top level, by inode number.
const TOP: [(&str, u64); 4] = [("cid", 2), ("anchors", 3), ("tags", 4), ("machines", 5)];

/// Inode numbers, handed out as things are looked up and kept for the
/// mount's life: a file's CID is the same inode wherever it's reached.
struct Inodes {
    all: Vec<Inode>,
    by_key: HashMap<Vec<u8>, u64>,
}

impl Inodes {
    fn new() -> Self {
        Self { all: vec![Inode::Root, Inode::Cids, Inode::Anchors, Inode::Tags, Inode::Machines], by_key: HashMap::new() }
    }

    fn get(&self, ino: u64) -> Option<Inode> {
        self.all.get(usize::try_from(ino.checked_sub(1)?).ok()?).cloned()
    }

    /// Whether an inode is still what's at its path, rather than what was
    /// replaced there, which the kernel may yet ask after.
    fn is_current(&self, ino: u64) -> bool {
        match self.get(ino) {
            Some(inode @ (Inode::Path(..) | Inode::Node(..) | Inode::Tag(_) | Inode::Loose(_) | Inode::Versions(..) | Inode::Job(..))) => self.by_key.get(&Self::key(&inode)) == Some(&ino),
            _ => true,
        }
    }

    /// A path of an anchor renamed, to a path of the same anchor or
    /// another: the inodes of it and what's under it are where they moved
    /// to, as the kernel takes them to be.
    fn renamed(&mut self, anchor: &Link, from: &Path, (other, to): (&Link, &Path)) {
        for (index, inode) in self.all.iter_mut().enumerate() {
            let Inode::Path(at, rel, via) = &*inode else {
                continue;
            };
            let Ok(rest) = rel.strip_prefix(from) else {
                continue;
            };
            if at != anchor {
                continue;
            }
            // One that's been replaced isn't what's there, wherever that goes
            if self.by_key.get(&Self::key(inode)) != Some(&u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1)) {
                continue;
            }
            let moved = Inode::Path(other.clone(), if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) }, via.clone());
            self.by_key.remove(&Self::key(inode));
            self.by_key.insert(Self::key(&moved), u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1));
            *inode = moved;
        }
    }

    /// What's reached through a name in a directory reached through
    /// another, as the kernel takes a renamed mount point to be.
    fn via_moved(&mut self, from: &(u64, Vec<u8>), to: &(u64, Vec<u8>)) {
        for (index, inode) in self.all.iter_mut().enumerate() {
            let (Inode::Path(_, _, via) | Inode::Node(_, via) | Inode::View(_, _, _, via)) = &*inode else {
                continue;
            };
            let Some(now) = filtered::moved(via, (from, to)) else {
                continue;
            };
            let mut moved = inode.clone();
            if let Inode::Path(_, _, via) | Inode::Node(_, via) | Inode::View(_, _, _, via) = &mut moved {
                *via = Some(now);
            }
            self.by_key.remove(&Self::key(inode));
            self.by_key.insert(Self::key(&moved), u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1));
            *inode = moved;
        }
    }

    /// One inode become another, as the kernel takes a renamed one to be.
    fn became(&mut self, from: &Inode, to: Inode) {
        let Some(&ino) = self.by_key.get(&Self::key(from)) else {
            return;
        };
        self.by_key.remove(&Self::key(from));
        self.by_key.insert(Self::key(&to), ino);
        if let Some(inode) = usize::try_from(ino.saturating_sub(1)).ok().and_then(|index| self.all.get_mut(index)) {
            *inode = to;
        }
    }

    /// The inode number of the directory an inode's in, as `..` lists it:
    /// where it was reached through, or for a path of an anchor, the path
    /// above it, or where the anchor's mounted. The top's is itself.
    fn parent(&mut self, ino: u64) -> u64 {
        match self.get(ino) {
            None | Some(Inode::Root | Inode::Cids | Inode::Anchors | Inode::Tags | Inode::Machines | Inode::Pointer(_)) => ROOT,
            Some(Inode::Tag(_)) => 4,
            Some(Inode::Loose(_)) => 3,
            Some(Inode::Node(_, via)) => via.map_or(2, |(dir, _)| dir),
            Some(Inode::Versions(_, _, via)) => via.map_or(3, |(dir, _)| dir),
            Some(Inode::Parents(_, via) | Inode::Views(_, via) | Inode::Job(_, _, via)) => via.map_or(ROOT, |(dir, _)| dir),
            Some(Inode::View(source, inside, path, via)) => match path.iter().rposition(|&byte| byte == b'/') {
                Some(end) => self.of(Inode::View(source, inside, path.get(..end).unwrap_or_default().to_vec(), via)),
                None if path.is_empty() => via.map_or(ROOT, |(dir, _)| dir),
                None => self.of(Inode::View(source, inside, Vec::new(), via)),
            },
            Some(Inode::Served(anchor, service, rel, via)) => match rel.parent() {
                Some(above) if !rel.as_os_str().is_empty() => self.of(Inode::Served(anchor, service, above.to_path_buf(), via)),
                Some(_) | None => via.map_or(3, |(dir, _)| dir),
            },
            Some(Inode::Path(anchor, rel, via)) => match rel.parent() {
                Some(above) if !rel.as_os_str().is_empty() && !above.as_os_str().is_empty() => self.of(Inode::Path(anchor, above.to_path_buf(), via)),
                // The anchor's top level, or what's right under it at the
                // top, where the root anchor is
                Some(_) | None => match (rel.as_os_str().is_empty(), via) {
                    (false, Some((ROOT, name))) if name.is_empty() => ROOT,
                    (false, via) => self.of(Inode::Path(anchor, PathBuf::new(), via)),
                    (true, Some((dir, _))) => dir,
                    (true, None) => 3,
                },
            },
        }
    }

    fn key(inode: &Inode) -> Vec<u8> {
        match inode {
            Inode::Tag(name) => [b"t".as_slice(), name.as_bytes()].concat(),
            Inode::Node(cid, via) => [b"n".as_slice(), &cid.to_bytes(), &Self::via_key(via)].concat(),
            Inode::Path(anchor, rel, via) => [b"p".as_slice(), &anchor.to_bytes(), &Self::via_key(via), &[0], rel.as_os_str().as_bytes()].concat(),
            Inode::Loose(name) => [b"l".as_slice(), name].concat(),
            Inode::Versions(anchor, rel, via) => [b"v".as_slice(), &anchor.to_bytes(), &Self::via_key(via), &[0], rel.as_os_str().as_bytes()].concat(),
            Inode::Parents(block, via) => [b"e".as_slice(), &block.to_bytes(), &Self::via_key(via)].concat(),
            Inode::Pointer(target) => [b"y".as_slice(), target].concat(),
            Inode::Job(name, part, via) => [b"j".as_slice(), &[u8::from(*part == jobs::Part::In)], &Self::via_key(via), name.as_bytes()].concat(),
            Inode::Views(source, via) => [b"w".as_slice(), &source.key(), &Self::via_key(via)].concat(),
            Inode::View(source, inside, path, via) => [b"i".as_slice(), &source.within(inside.clone(), path.clone()).key(), &Self::via_key(via)].concat(),
            Inode::Served(anchor, service, rel, via) => {
                [b"s".as_slice(), &anchor.to_bytes(), &Self::via_key(via), service.as_bytes(), &[0], rel.as_os_str().as_bytes()].concat()
            },
            Inode::Root | Inode::Cids | Inode::Anchors | Inode::Tags | Inode::Machines => Vec::new(),
        }
    }

    /// A via as part of a key: 1, its directory's number, its name's
    /// length and its name; or 0.
    fn via_key(via: &Via) -> Vec<u8> {
        via.as_ref().map_or_else(|| vec![0], |(dir, name)| {
            [&[1][..], &dir.to_be_bytes(), &u64::try_from(name.len()).unwrap_or(u64::MAX).to_be_bytes(), name].concat()
        })
    }

    fn of(&mut self, inode: Inode) -> u64 {
        let key = match &inode {
            Inode::Tag(_) | Inode::Node(..) | Inode::Path(..) | Inode::Loose(_) | Inode::Served(..) | Inode::Versions(..) | Inode::Parents(..) | Inode::Pointer(_) | Inode::Views(..) | Inode::View(..) | Inode::Job(..) => Self::key(&inode),
            Inode::Root => return 1,
            Inode::Cids => return 2,
            Inode::Anchors => return 3,
            Inode::Tags => return 4,
            Inode::Machines => return 5,
        };
        if let Some(&ino) = self.by_key.get(&key) {
            return ino;
        }
        self.all.push(inode);
        let ino = u64::try_from(self.all.len()).unwrap_or(u64::MAX);
        self.by_key.insert(key, ino);
        ino
    }
}

/// Structure blocks (directories, file roots) by CID, and how many bytes
/// they are.
type Blocks = (HashMap<Vec<u8>, Arc<[u8]>>, usize);

/// A directory's entries by name: each one's block, and the size it's said
/// to be.
type Named = Arc<HashMap<Vec<u8>, (Link, Option<u64>)>>;

/// Structure blocks, as fetched: what a path's resolved through again and
/// again. A CID's block never changes, so nothing here is ever stale; it's
/// only bounded.
static STRUCTURE: std::sync::LazyLock<Mutex<Blocks>> = std::sync::LazyLock::new(|| Mutex::new((HashMap::new(), 0)));

/// How many bytes of structure blocks are kept.
const STRUCTURE_BYTES: usize = 64 << 20;

/// Directories' entries by name, by CID, as `Cached::entry` found them.
static DIRECTORIES: std::sync::LazyLock<Mutex<HashMap<Vec<u8>, Named>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// How many directories' entries are kept.
const DIRECTORIES_MOST: usize = 4096;

/// A catalog, what paths are resolved through cached.
struct Cached<'a>(&'a Catalog);

impl Cached<'_> {
    fn dir(cid: &Link) -> Option<Named> {
        DIRECTORIES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&cid.to_bytes()).cloned()
    }
}

impl export::Fetch for Cached<'_> {
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
        if cid.codec() == crate::cid::RAW_CODEC {
            return self.0.fetch(cid);
        }
        let key = cid.to_bytes();
        if let Some(block) = STRUCTURE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).0.get(&key) {
            return Ok(block.to_vec());
        }
        let block = self.0.fetch(cid)?;
        let kept: Arc<[u8]> = Arc::from(block.as_slice());
        let mut cache = STRUCTURE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.1.saturating_add(block.len()) > STRUCTURE_BYTES {
            cache.0.clear();
            cache.1 = 0;
        }
        cache.1 = cache.1.saturating_add(block.len());
        cache.0.insert(key, kept);
        drop(cache);
        Ok(block)
    }

    fn prefetch(&self, cids: &[Link]) {
        self.0.prefetch(cids);
    }

    fn same_file(&self, cid: &Link) -> io::Result<Option<Link>> {
        self.0.same_file(cid)
    }

    fn is_dir(&self, cid: &Link) -> io::Result<bool> {
        if cid.codec() == crate::cid::RAW_CODEC {
            return Ok(false);
        }
        if Self::dir(cid).is_some() {
            return Ok(true);
        }
        Ok(export::stat(self, cid)?.is_dir())
    }

    fn entry(&self, dir: &Link, name: &[u8]) -> io::Result<Option<(Link, Option<u64>)>> {
        if let Some(entries) = Self::dir(dir) {
            return Ok(entries.get(name).cloned());
        }
        let entries: Named = Arc::new(export::list(self, dir)?.into_iter().map(|entry| (entry.name, (entry.cid, entry.size))).collect());
        let found = entries.get(name).cloned();
        let mut cache = DIRECTORIES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= DIRECTORIES_MOST {
            cache.clear();
        }
        cache.insert(dir.to_bytes(), entries);
        drop(cache);
        Ok(found)
    }
}

/// An entry of a directory: its name, inode number and type.
pub type Entry = (Vec<u8>, u64, FileType);

/// The soup, mounted.
pub struct Soup {
    id: u64,
    open: Arc<dyn Fn() -> crate::store::Result<Catalog> + Send + Sync>,
    /// Where anchors' work directories go, if anchors are writable.
    work: Option<PathBuf>,
    /// Files open, by handle: those written to, or in a work directory.
    handles: Mutex<HashMap<u64, Handle>>,
    /// What files opened to read before there was anything in their
    /// anchors' work directories are of: what they'll read, whatever's
    /// written there after, as a file replaced stays as it was to whoever
    /// has it open.
    pinned: Mutex<HashMap<u64, Link>>,
    committer: Arc<Committer>,
    fetcher: Option<Arc<Fetcher>>,
    /// Files of overlays being copied as they're read and written.
    filler: Arc<write::Filler>,
    inodes: Arc<Mutex<Inodes>>,
    /// The sizes directories say raw blocks are, by CID, so a listing
    /// needn't fetch every file in it to say how big each is. Advisory,
    /// as a stat's size is: reading reads what's there.
    sizes: Mutex<HashMap<Vec<u8>, u64>>,
    /// When each version in a `name@@/` was set, by that directory's inode
    /// number and the version's name there: the time a directory of them
    /// is shown with, as a directory block says none.
    set_at: Mutex<HashMap<(u64, Vec<u8>), SystemTime>>,
    /// What's under each name of `tags/` looked up, named, and when that
    /// was worked out (see `tag_entries`).
    tag_entries: Mutex<HashMap<String, TagEntries>>,
    /// Directory listings open, by handle.
    listings: Arc<Mutex<HashMap<u64, std::sync::Arc<Vec<Entry>>>>>,
    /// What's in each `name@^/` looked up, by its inode number, and when
    /// that was worked out (see `parents`).
    parents: Mutex<HashMap<u64, (std::time::Instant, parents::Parents)>>,
    /// What's kept of archives and members read through views.
    viewed: crate::view::through::Viewed,
    /// Directories' rules files as last read, by anchor and path.
    rules: Mutex<HashMap<(Vec<u8>, PathBuf), RulesRead>>,
    next_handle: Arc<AtomicU64>,
    uid: u32,
    gid: u32,
    /// Where it's mounted, for symlinks to anchors.
    dir: Option<PathBuf>,
    /// The services anchors served by this node are reached through, and
    /// the threads requests of them are answered on.
    served: Arc<served::Servers>,
    pool: served::Pool,
    /// The commands whose reading and writing is noted (`hk derive run`).
    watching: crate::making::Watching,
}

/// A directory's rules file, as read: which it was, and its rules.
struct RulesRead {
    /// Its CID, or its size, mtime and inode in a work directory.
    which: Vec<u8>,
    rules: Arc<rules::Rules>,
}

/// Whether a symlink's target is to an anchor: `/anchors/<anchor>`, or
/// under it.
fn to_anchor(target: &[u8]) -> bool {
    let Some(rest) = target.strip_prefix(b"/anchors/") else {
        return false;
    };
    let name = rest.split(|&byte| byte == b'/').next().unwrap_or_default();
    std::str::from_utf8(name).ok().and_then(|name| name.parse::<Link>().ok()).is_some_and(|cid| crate::claim::is_anchor(&cid))
}

/// Whether a symlink's target is somewhere in the soup: to an anchor, or a
/// view of something (see `view::linked`).
fn in_soup(target: &[u8]) -> bool {
    to_anchor(target) || crate::view::linked(target).is_some()
}

/// Where a path of an anchor is in its work directory, under `work`.
fn work_path(work: &Path, anchor: &Link, rel: &Path) -> PathBuf {
    let dir = work.join(anchor.to_string());
    if rel.as_os_str().is_empty() { dir } else { dir.join(rel) }
}

/// What's at a path of an anchor.
enum At {
    /// Something in its work directory.
    Work(std::fs::Metadata),
    /// A block of what the anchor had, with the size its link says.
    Base(Link, Option<u64>),
}

/// What something in a work directory is.
fn work_kind(path: &Path, meta: &std::fs::Metadata) -> Result<Kind, Errno> {
    if meta.is_dir() {
        Ok(Kind::Directory(Meta::of_dir(meta)))
    } else if meta.file_type().is_symlink() {
        Ok(Kind::Symlink(std::fs::read_link(path).map_err(|e| errno(&e))?.into_os_string().into_vec()))
    } else {
        Ok(Kind::File(meta.len(), Meta::of_file(meta)))
    }
}

/// Up to `size` bytes of a file from `offset`.
fn read_file(file: &std::fs::File, offset: u64, size: usize) -> Result<Vec<u8>, Errno> {
    use std::os::unix::fs::FileExt as _;
    let mut buf = vec![0; size];
    let mut read = 0;
    while read < size {
        match file.read_at(buf.get_mut(read..).unwrap_or_default(), offset.saturating_add(u64::try_from(read).unwrap_or(u64::MAX))) {
            Ok(0) => break,
            Ok(n) => read = read.saturating_add(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
            Err(e) => return Err(errno(&e)),
        }
    }
    buf.truncate(read);
    Ok(buf)
}

fn errno(e: &io::Error) -> Errno {
    match e.kind() {
        io::ErrorKind::NotFound => Errno::ENOENT,
        io::ErrorKind::IsADirectory => Errno::EISDIR,
        io::ErrorKind::NotADirectory => Errno::ENOTDIR,
        io::ErrorKind::Unsupported => Errno::EOPNOTSUPP,
        io::ErrorKind::InvalidFilename => Errno::ENAMETOOLONG,
        _ => {
            say_failed(&e.to_string());
            Errno::EIO
        },
    }
}

fn store_errno(e: crate::store::Error) -> Errno {
    errno(&io::Error::other(e))
}

/// How long the same failure goes unsaid again: a program retrying a read
/// would otherwise fill the log with it.
const SAID_AGAIN: Duration = Duration::from_secs(10);

/// Say what an `EIO` stands for, which the program reading sees only as
/// "Input/output error": a block not here, the database busy, a file
/// kept in place that's changed.
fn say_failed(what: &str) {
    static LAST: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if last.as_ref().is_some_and(|(said, when)| said == what && when.elapsed() < SAID_AGAIN) {
        return;
    }
    eprintln!("input/output error: {what}");
    *last = Some((what.to_owned(), std::time::Instant::now()));
}

impl Soup {
    /// The soup as the account the catalog `open` opens acts for sees
    /// it, asking `fetcher` for what isn't here, if there's a node to ask.
    pub fn new(open: Opener, fetcher: Option<Fetcher>) -> Self {
        let fetcher = fetcher.map(Arc::new);
        // Every catalog it opens, the committer's too, fetches what isn't
        // here: what an overlay's over, or a fork's heads, may be elsewhere
        let through: Option<crate::store::Fetcher> = fetcher.clone().map(|fetcher| -> crate::store::Fetcher { fetcher });
        let open: Arc<dyn Fn() -> crate::store::Result<Catalog> + Send + Sync> = Arc::new(move || {
            let mut catalog = open()?;
            if let Some(through) = &through {
                catalog.fetch_through(Arc::clone(through));
            }
            Ok(catalog)
        });
        let filler = Arc::new(Filler::new(None));
        Self {
            id: SOUPS.fetch_add(1, Ordering::Relaxed),
            committer: Arc::new(Committer::new(Arc::clone(&open), Arc::clone(&filler))),
            filler,
            open,
            work: None,
            handles: Mutex::new(HashMap::new()),
            fetcher,
            inodes: Arc::new(Mutex::new(Inodes::new())),
            sizes: Mutex::new(HashMap::new()),
            set_at: Mutex::new(HashMap::new()),
            tag_entries: Mutex::new(HashMap::new()),
            parents: Mutex::new(HashMap::new()),
            viewed: crate::view::through::Viewed::default(),
            listings: Arc::new(Mutex::new(HashMap::new())),
            rules: Mutex::new(HashMap::new()),
            pinned: Mutex::new(HashMap::new()),
            next_handle: Arc::new(AtomicU64::new(1)),
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
            dir: None,
            served: Arc::new(served::Servers::none()),
            pool: served::Pool::default(),
            watching: crate::making::Watching::default(),
        }
    }

    /// Noting what commands watched in `repo` read and write.
    #[must_use]
    pub fn watching(mut self, repo: &Path) -> Self {
        self.watching = crate::making::Watching::new(repo);
        self
    }

    /// How long the kernel may take what it's told of an inode as still
    /// so: nothing served, which is as its server says now.
    fn ttl(&self, ino: u64) -> Duration {
        if self.is_served(ino) { Duration::ZERO } else { TTL }
    }

    /// Anchors served by this node, by its peer ID, reached through the
    /// services `repo`'s configuration says.
    #[must_use]
    pub fn serving(mut self, repo: PathBuf, node: Vec<u8>) -> Self {
        self.served = Arc::new(served::Servers::new(repo, node));
        self
    }

    /// Mounted at `dir`, so symlinks to `/anchors/…` are to anchors there.
    #[must_use]
    pub fn at_dir(mut self, dir: PathBuf) -> Self {
        self.dir = Some(dir);
        self
    }

    /// The root anchor of the account this acts for, if it has one.
    fn root(catalog: &Catalog) -> Result<Option<Link>, Errno> {
        catalog.root_anchor().map_err(store_errno)
    }

    /// A symlink's target as it's shown: one to `/anchors/<anchor>`, or a
    /// view's, is to it where the soup's mounted.
    fn shown(&self, target: Vec<u8>) -> Vec<u8> {
        match &self.dir {
            Some(dir) if in_soup(&target) => [dir.as_os_str().as_bytes(), &target].concat(),
            _ => target,
        }
    }

    /// A symlink's target as it's kept: one to an anchor where the soup's
    /// mounted, or through a name of the root's for one, is to
    /// `/anchors/<anchor>`, wherever it's mounted next.
    pub(crate) fn stored(&self, catalog: &Catalog, target: &Path) -> Result<PathBuf, Errno> {
        let Some(rest) = self.dir.as_ref().and_then(|dir| target.strip_prefix(dir).ok()) else {
            return Ok(target.to_path_buf());
        };
        let kept = Path::new("/").join(rest);
        if in_soup(kept.as_os_str().as_bytes()) {
            return Ok(kept);
        }
        let mut names = rest.components();
        if let (Some(std::path::Component::Normal(name)), Some(root)) = (names.next(), Self::root(catalog)?)
            && let Some(At::Work(_) | At::Base(..)) = self.at(catalog, &root, Path::new(name))?
            && let Kind::Symlink(named) = self.kind_kept(catalog, &Inode::Path(root, PathBuf::from(name), None))?
            && to_anchor(&named)
        {
            return Ok(Path::new(OsStr::from_bytes(&named)).join(names.as_path()));
        }
        Ok(target.to_path_buf())
    }

    /// Anchors writable, their work directories under `work`.
    #[must_use]
    pub fn writable(mut self, work: PathBuf) -> Self {
        self.filler = Arc::new(Filler::new(Some(work.clone())));
        self.committer = Arc::new(Committer::new(Arc::clone(&self.open), Arc::clone(&self.filler)));
        self.work = Some(work);
        self
    }

    /// The catalog, as opened on this thread.
    /// Wait to be the one changing anything: see `Committer::writing`.
    fn writing(&self) -> crate::doing::Passing<'_> {
        self.committer.writing()
    }

    fn catalog(&self) -> Result<std::rc::Rc<Catalog>, Errno> {
        if let Some(catalog) = CATALOGS.with_borrow(|catalogs| catalogs.get(&self.id).cloned()) {
            return Ok(catalog);
        }
        let catalog = std::rc::Rc::new((self.open)().map_err(store_errno)?);
        // What's asked of a filesystem can't be tried again later: it fails
        // in whatever's asking
        catalog.wait_for_writers(WRITER_WAIT).map_err(store_errno)?;
        CATALOGS.with_borrow_mut(|catalogs| catalogs.insert(self.id, std::rc::Rc::clone(&catalog)));
        Ok(catalog)
    }

    fn inodes(&self) -> std::sync::MutexGuard<'_, Inodes> {
        self.inodes.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn inode(&self, ino: u64) -> Result<Inode, Errno> {
        self.inodes().get(ino).ok_or(Errno::ENOENT)
    }

    /// Whether a block's this account's to see, fetching it if it's not
    /// here.
    fn reachable(&self, catalog: &Catalog, cid: &Link) -> Result<bool, Errno> {
        if catalog.visible(cid.multihash()).map_err(store_errno)? {
            return Ok(true);
        }
        // A whole file's CID, which is no block, is as reachable as the
        // layout it's said to be the same as, here or by members
        let same = |catalog: &Catalog| match export::Fetch::same_file(catalog, cid) {
            Ok(layout) => Ok(layout),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(errno(&e)),
        };
        if let Some(layout) = same(catalog)? {
            return self.reachable(catalog, &layout);
        }
        match &self.fetcher {
            Some(fetcher) if catalog.worth_asking_for(cid) && fetcher(std::slice::from_ref(cid)) => {
                if catalog.visible(cid.multihash()).map_err(store_errno)? {
                    return Ok(true);
                }
                same(catalog)?.map_or(Ok(false), |layout| self.reachable(catalog, &layout))
            },
            _ => Ok(false),
        }
    }

    /// Note the sizes a directory says its raw entries are.
    fn note_sizes(&self, entries: &[export::Listed]) {
        let mut sizes = self.sizes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in entries {
            if let Some(size) = entry.size
                && entry.cid.codec() == crate::cid::RAW_CODEC
            {
                sizes.insert(entry.cid.to_bytes(), size);
            }
        }
    }

    /// What an inode is, symlinks' targets as they're shown.
    fn kind(&self, catalog: &Catalog, inode: &Inode) -> Result<Kind, Errno> {
        Ok(match self.kind_kept(catalog, inode)? {
            Kind::Symlink(target) => Kind::Symlink(self.shown(target)),
            kind => kind,
        })
    }

    /// What's at a name in a directory, as it's shown there. A link to an
    /// anchor is a mount point: the anchor, as a directory (or file) of
    /// that place's own (an empty directory, if it's nothing yet), unless
    /// the anchor's already above it, or what it is isn't here, when it's
    /// the link. A directory is one of that place's own too.
    fn placed(&self, catalog: &Catalog, dir: u64, name: &[u8], inode: Inode) -> Result<(Inode, Kind), Errno> {
        let kind = self.kind_kept(catalog, &inode)?;
        self.placed_as(catalog, (dir, name), inode, kind, true)
    }

    /// As `placed`, of an inode whose kind, as it's kept, is known. One
    /// that's only `listed` needn't have its size, if that's long to find.
    fn placed_as(&self, catalog: &Catalog, (dir, name): (u64, &[u8]), inode: Inode, kind: Kind, listed: bool) -> Result<(Inode, Kind), Errno> {
        let via = Some((dir, name.to_vec()));
        match kind {
            Kind::Symlink(target) => match self.mount_point(catalog, dir, &target, via)? {
                Some(mounted) => {
                    if let Inode::Path(anchor, _, _) = &mounted
                        && self.work.is_some()
                    {
                        let pace = self.settings_for(catalog, dir, name, true, None)?.pace;
                        self.committer.floor(anchor, pace.unwrap_or_default());
                    }
                    let kind = self.kind(catalog, &mounted)?;
                    Ok((mounted, kind))
                },
                None => match self.view_linked(catalog, dir, &target, Some((dir, name.to_vec())))? {
                    Some(view) if listed && matches!(&view, Inode::View(_, inside, ..) if inside.is_file()) => Ok((view, Kind::File(0, Meta::default()))),
                    Some(view) => {
                        let kind = self.kind_kept(catalog, &view)?;
                        Ok((view, kind))
                    },
                    None => Ok((inode, Kind::Symlink(self.shown(target)))),
                },
            },
            Kind::Directory(_) => Ok((
                match inode {
                    Inode::Node(cid, None) => Inode::Node(cid, via),
                    inode => inode,
                },
                kind,
            )),
            kind @ Kind::File(..) => Ok((inode, kind)),
        }
    }

    /// The anchor a link in `dir` is to: within another user's view of an
    /// anchor, their view of it, as they see it, not this user's own.
    fn as_seen_in(&self, catalog: &Catalog, dir: u64, anchor: Link) -> Result<Link, Errno> {
        if let Inode::Path(within, ..) = self.inode(dir)?
            && let Some((_, owner)) = crate::claim::viewed(&within)
            && catalog.user().map_err(store_errno)?.as_ref() != Some(&owner)
            && let Some(theirs) = crate::claim::view(&anchor, &owner)
        {
            return Ok(theirs);
        }
        Ok(anchor)
    }

    /// What a link in `dir` mounts, if it's to an anchor itself (not into
    /// one), which is nothing yet or something here, and isn't above
    /// `dir`.
    fn mount_point(&self, catalog: &Catalog, dir: u64, target: &[u8], via: Via) -> Result<Option<Inode>, Errno> {
        let Some(anchor) = crate::claim::anchor_target(target) else {
            return Ok(None);
        };
        let anchor = self.as_seen_in(catalog, dir, anchor)?;
        if let Some(service) = self.served.route(catalog, &anchor)? {
            if self.above(catalog, dir)?.contains(&anchor) {
                return Ok(None);
            }
            return Ok(Some(Inode::Served(anchor, service, PathBuf::new(), via)));
        }
        if let Some(value) = Self::anchor_root(catalog, &anchor)?
            && !self.reachable(catalog, &value)?
        {
            return Ok(None);
        }
        if self.above(catalog, dir)?.contains(&anchor) {
            return Ok(None);
        }
        Ok(Some(Inode::Path(anchor, PathBuf::new(), via)))
    }

    /// What the rules say of what's made at a name in a directory, a
    /// directory if `dir`, by `app` if it's known: the root's top's rules
    /// file, then each directory's from the
    /// top down, through mount points, a nearer one saying over a farther.
    fn settings_for(&self, catalog: &Catalog, parent: u64, name: &[u8], dir: bool, app: Option<&str>) -> Result<rules::Settings, Errno> {
        // Each directory up from the name, with the path to it from there
        let mut chain: Vec<(Link, PathBuf, PathBuf)> = Vec::new();
        let mut below = PathBuf::from(OsStr::from_bytes(name));
        let mut at = parent;
        let mut topped = false;
        for _ in 0..65536 {
            let (anchor, rel, via) = match self.inode(at)? {
                Inode::Root => match Self::root(catalog)? {
                    Some(root) => (root, PathBuf::new(), Some((ROOT, Vec::new()))),
                    None => break,
                },
                Inode::Path(anchor, rel, via) => (anchor, rel, via),
                _ => break,
            };
            let mut dir = rel.clone();
            loop {
                let from = rel.strip_prefix(&dir).unwrap_or(&rel).join(&below);
                chain.push((anchor.clone(), dir.clone(), from));
                if !dir.pop() {
                    break;
                }
            }
            below = rel.join(&below);
            match via {
                Some((up, point)) if !point.is_empty() => {
                    below = Path::new(OsStr::from_bytes(filtered::named(&point))).join(&below);
                    at = up;
                },
                // The root anchor, at the top
                Some(_) => {
                    topped = true;
                    break;
                },
                None => break,
            }
        }
        let mut settings = rules::Settings::default();
        if !topped && let Some(root) = Self::root(catalog)? {
            settings = self.rules_at(catalog, &root, Path::new(""))?.apply(settings, &below, dir, app);
        }
        for (anchor, dir_rel, from) in chain.iter().rev() {
            settings = self.rules_at(catalog, anchor, dir_rel)?.apply(settings, from, dir, app);
        }
        Ok(settings)
    }

    /// A directory's rules, from its rules file, read again only once
    /// it's another file. What isn't a rule is said as it's read.
    fn rules_at(&self, catalog: &Catalog, anchor: &Link, dir: &Path) -> Result<Arc<rules::Rules>, Errno> {
        use std::os::unix::fs::MetadataExt as _;
        let key = (anchor.to_bytes(), dir.to_path_buf());
        let file = dir.join(rules::FILE);
        let at = self.at(catalog, anchor, &file)?;
        // A soup whose top's never been committed has the rules its file
        // will start as, read as if it were there
        let first = at.is_none() && dir.as_os_str().is_empty() && Self::root(catalog)?.as_ref() == Some(anchor) && catalog.anchor_shown(anchor).map_err(store_errno)?.is_none();
        let which = match &at {
            Some(At::Work(meta)) if meta.is_file() => [&meta.len().to_be_bytes()[..], &meta.mtime_nsec().to_be_bytes(), &meta.mtime().to_be_bytes(), &meta.ino().to_be_bytes()].concat(),
            Some(At::Base(cid, _)) => cid.to_bytes(),
            _ if first => b"first".to_vec(),
            _ => Vec::new(),
        };
        if let Some(read) = self.rules.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key)
            && read.which == which
        {
            return Ok(Arc::clone(&read.rules));
        }
        let text = match at {
            Some(At::Work(meta)) if meta.is_file() => {
                let file = std::fs::File::open(self.work_path(anchor, &file).ok_or(Errno::ENOENT)?).map_err(|e| errno(&e))?;
                read_file(&file, 0, rules::MOST)?
            },
            Some(At::Base(cid, _)) => export::read_at(catalog, &cid, 0, rules::MOST).unwrap_or_default(),
            _ if first => rules::FIRST.as_bytes().to_vec(),
            _ => Vec::new(),
        };
        let (rules, errors) = rules::Rules::parse(&String::from_utf8_lossy(&text));
        for e in errors {
            eprintln!("{} in anchor {anchor}: {e}", file.display());
        }
        let rules = Arc::new(rules);
        self.rules.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, RulesRead { which, rules: Arc::clone(&rules) });
        Ok(rules)
    }

    /// The anchors a directory is in, from it up to the top.
    fn above(&self, catalog: &Catalog, dir: u64) -> Result<Vec<Link>, Errno> {
        let mut anchors = Vec::new();
        let mut at = dir;
        // A directory's reached in finitely many steps; the bound's only
        // against a mistake
        for _ in 0..65536 {
            match self.inode(at)? {
                Inode::Root => {
                    anchors.extend(Self::root(catalog)?);
                    break;
                },
                Inode::Path(anchor, _, via) => {
                    anchors.push(anchor);
                    match via {
                        Some((up, _)) => at = up,
                        None => break,
                    }
                },
                Inode::Node(_, Some((up, _))) => at = up,
                _ => break,
            }
        }
        Ok(anchors)
    }

    fn kind_kept(&self, catalog: &Catalog, inode: &Inode) -> Result<Kind, Errno> {
        match inode {
            Inode::Node(cid, _) if cid.codec() == crate::cid::RAW_CODEC => {
                let said = self.sizes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&cid.to_bytes()).copied();
                said.map_or_else(
                    || export::stat(&Cached(catalog), cid).map_err(|e| errno(&e)),
                    |size| Ok(Kind::File(size, Meta::default())),
                ).and_then(|kind| Self::timed(catalog, cid, kind))
            },
            Inode::Node(cid, _) => export::stat(&Cached(catalog), cid).map_err(|e| errno(&e)).and_then(|kind| Self::timed(catalog, cid, kind)),
            Inode::Path(anchor, rel, _) => self.kind_at(catalog, anchor, rel, self.at(catalog, anchor, rel)?),
            Inode::Loose(name) => {
                let path = self.loose_path(name).ok_or(Errno::ENOENT)?;
                let meta = std::fs::symlink_metadata(&path).map_err(|e| errno(&e))?;
                work_kind(&path, &meta)
            },
            Inode::Served(anchor, service, rel, _) => self.served_kind(catalog, anchor, service, rel),
            Inode::Pointer(target) => Ok(Kind::Symlink(target.clone())),
            Inode::View(source, inside, path, _) => self.viewed.kind(&Cached(catalog), (source, inside), path).map_err(|e| errno(&e)),
            // The root anchor, whose time it has, if that's here to say
            Inode::Root => Ok(Self::root(catalog)?
                .and_then(|root| self.at(catalog, &root, Path::new("")).and_then(|at| self.kind_at(catalog, &root, Path::new(""), at)).ok())
                .filter(Kind::is_dir)
                .unwrap_or_else(|| Kind::Directory(Meta::default()))),
            _ => Ok(Kind::Directory(Meta::default())),
        }
    }

    /// What a block is, with the mtime its import said if it says none.
    fn timed(catalog: &Catalog, cid: &Link, mut kind: Kind) -> Result<Kind, Errno> {
        if let Kind::File(_, meta) | Kind::Directory(meta) = &mut kind
            && meta.mtime.is_none()
        {
            meta.mtime = catalog.mtime_of(cid.multihash()).map_err(store_errno)?.map(|seconds| (seconds, 0));
        }
        Ok(kind)
    }

    /// What's at a path of an anchor is, as it's kept, from what `at` says
    /// is there.
    fn kind_at(&self, catalog: &Catalog, anchor: &Link, rel: &Path, at: Option<At>) -> Result<Kind, Errno> {
        match at {
            // An anchor that's nothing yet is an empty directory
            None if rel.as_os_str().is_empty() => Ok(Kind::Directory(Meta::default())),
            None => Err(Errno::ENOENT),
            Some(At::Work(meta)) => work_kind(&self.work_path(anchor, rel).unwrap_or_default(), &meta),
            Some(At::Base(cid, size)) => {
                if let Some(size) = size.filter(|_| cid.codec() == crate::cid::RAW_CODEC) {
                    return Self::timed(catalog, &cid, Kind::File(size, Meta::default()));
                }
                self.kind_kept(catalog, &Inode::Node(cid, None))
            },
        }
    }

    /// Where a path of an anchor is in its work directory, if anchors are
    /// writable.
    fn work_path(&self, anchor: &Link, rel: &Path) -> Option<PathBuf> {
        Some(work_path(self.work.as_ref()?, anchor, rel))
    }

    /// What an anchor is now, if it's anything.
    fn anchor_root(catalog: &Catalog, anchor: &Link) -> Result<Option<Link>, Errno> {
        catalog.anchor_shown(anchor).map_err(store_errno)
    }

    /// What's at a path of an anchor: what's in its work directory, else
    /// what the anchor had there, after marks.
    fn at(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<Option<At>, Errno> {
        if let Some(path) = self.work_path(anchor, rel) {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => return Ok(Some(At::Work(meta))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {},
                Err(e) => return Err(errno(&e)),
            }
        }
        Ok(Self::base_at(catalog, anchor, rel)?.map(|(cid, size)| At::Base(cid, size)))
    }

    /// What the anchor had at a path, after marks, whatever's in the work
    /// directory.
    fn base_at(catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<overlay::Base, Errno> {
        let (root, marks) = catalog.anchor_state(anchor).map_err(store_errno)?;
        overlay::resolve(&Cached(catalog), root, rel, &marks).map_err(|e| errno(&e))
    }

    /// What a name in a directory of an anchor is, and its kind as it's
    /// kept, if that's been found: a path of the anchor, or, if nothing's
    /// there and the name's another with `@@` after it, that one's versions,
    /// or with `.@@`, the directory's own.
    fn path_named(&self, catalog: &Catalog, (anchor, rel, via): (Link, PathBuf, Via), (dir, name): (u64, &OsStr)) -> Result<(Inode, Option<Kind>), Errno> {
        let child = rel.join(name);
        if let Some(at) = self.at(catalog, &anchor, &child)? {
            let kind = self.kind_at(catalog, &anchor, &child, Some(at))?;
            return Ok((Inode::Path(anchor, child, via), Some(kind)));
        }
        let named = name.as_bytes().strip_suffix(VERSIONS).filter(|named| !named.is_empty()).ok_or(Errno::ENOENT)?;
        // `.@@` is the directory's own, at the top the root anchor's
        let of = if named == b"." { rel } else { rel.join(OsStr::from_bytes(named)) };
        Ok((self.versions_of(catalog, (anchor, of), (dir, name))?, None))
    }

    /// A CID, or an anchor if `anchor`, by its short name (see
    /// `crate::store::short`): a link to it in full, beside it, so
    /// `readlink` says it. Nothing if no one, or more than one, ends so.
    fn short_pointer(catalog: &Catalog, name: &OsStr, anchor: bool) -> Result<Inode, Errno> {
        let text = name.to_str().ok_or(Errno::ENOENT)?;
        let mut found = catalog.by_short(text).map_err(store_errno)?;
        found.retain(|cid| !anchor || crate::claim::is_anchor(cid));
        match found.as_slice() {
            [one] => Ok(Inode::Pointer(one.to_string().into_bytes())),
            _ => Err(Errno::ENOENT),
        }
    }

    /// A name of `tags/`, if it's there: a tag, or a query of them, as
    /// `crate::tags::shown` writes them.
    fn tag_named(catalog: &Catalog, name: &OsStr) -> Result<Inode, Errno> {
        let name = name.to_str().and_then(crate::tags::unshown).ok_or(Errno::ENOENT)?;
        let name = name.as_str();
        if !crate::tags::is_there(catalog, name).map_err(store_errno)? {
            return Err(Errno::ENOENT);
        }
        Ok(Inode::Tag(name.to_owned()))
    }

    /// What's under a name of `tags/` and here to read, each named as
    /// `crate::tags::named` names it: as worked out at most a `TTL` ago,
    /// so a listing's names are what each in it is looked up by.
    fn tag_entries(&self, catalog: &Catalog, name: &str) -> Result<Tagged, Errno> {
        let known = self.tag_entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(name).filter(|(when, _)| when.elapsed() < TTL).map(|(_, entries)| Arc::clone(entries));
        if let Some(entries) = known {
            return Ok(entries);
        }
        let mut here = Vec::new();
        for block in crate::tags::members(catalog, name).map_err(store_errno)? {
            if self.reachable(catalog, &block)? {
                here.push(block);
            }
        }
        let hints = crate::tags::hints(catalog, name).map_err(store_errno)?;
        let entries = Arc::new(crate::tags::named(catalog, &here, &hints).map_err(store_errno)?);
        self.tag_entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_owned(), (std::time::Instant::now(), Arc::clone(&entries)));
        Ok(entries)
    }

    /// What's under a name of `tags/` by its name there, or as
    /// `crate::tags::alias` finds it: by its CID, its mark, or any name a
    /// directory gives it.
    fn tagged_named(&self, catalog: &Catalog, tag: &str, name: &OsStr) -> Result<Inode, Errno> {
        let entries = self.tag_entries(catalog, tag)?;
        if let Some((_, block)) = entries.iter().find(|(named, _)| named.as_slice() == name.as_bytes()) {
            return Ok(Inode::Node(block.clone(), None));
        }
        let blocks: Vec<Link> = entries.iter().map(|(_, block)| block.clone()).collect();
        let found = crate::tags::alias(catalog, &blocks, name.as_bytes()).map_err(store_errno)?;
        found.map(|block| Inode::Node(block, None)).ok_or(Errno::ENOENT)
    }

    /// A version of a path of an anchor, by its name in its versions'
    /// directory, and its kind if it's a file whose size is said.
    fn version_named(&self, catalog: &Catalog, (anchor, rel): (&Link, &Path), (dir, name): (u64, &OsStr)) -> Result<(Inode, Option<Kind>), Errno> {
        let versions = crate::fs::log(catalog, anchor, rel).map_err(store_errno)?;
        let version = name.to_str().and_then(|name| crate::fs::version_named(&versions, name)).ok_or(Errno::ENOENT)?;
        // By the name it's looked up by, which may be `-1` or have no 0s
        self.note_set(dir, &[crate::fs::Numbered { name: name.to_string_lossy().into_owned(), ..version.clone() }]);
        let kind = version.size.filter(|_| version.cid.codec() == crate::cid::RAW_CODEC).map(|size| Self::timed(catalog, &version.cid, Kind::File(size, Meta::default()))).transpose()?;
        // Reached through its versions, so it's shown with when it was set
        Ok((Inode::Node(version.cid, Some((dir, name.as_bytes().to_vec()))), kind))
    }

    /// The versions of a path of an anchor, as looked up by a name in a
    /// directory: of the anchor a mount point there names, if it's one;
    /// none if it's never been anything.
    fn versions_of(&self, catalog: &Catalog, (anchor, rel): (Link, PathBuf), (dir, name): (u64, &OsStr)) -> Result<Inode, Errno> {
        let mounted = match self.at(catalog, &anchor, &rel)? {
            Some(at) => match self.kind_at(catalog, &anchor, &rel, Some(at))? {
                Kind::Symlink(target) => crate::claim::anchor_target(&target),
                _ => None,
            },
            None => None,
        };
        let (anchor, rel) = mounted.map_or((anchor, rel), |mounted| (mounted, PathBuf::new()));
        if crate::fs::log(catalog, &anchor, &rel).map_err(store_errno)?.is_empty() {
            return Err(Errno::ENOENT);
        }
        Ok(Inode::Versions(anchor, rel, Some((dir, name.as_bytes().to_vec()))))
    }

    /// A directory of an anchor's entries: its work directory's over what
    /// the anchor had there.
    fn overlay_entries(&self, catalog: &Catalog, anchor: &Link, rel: &Path, via: &Via) -> Result<Vec<(Vec<u8>, Inode)>, Errno> {
        let (root, marks) = catalog.anchor_state(anchor).map_err(store_errno)?;
        let mut names: BTreeSet<Vec<u8>> = BTreeSet::new();
        // Under a file in the work directory, the anchor's had nothing
        let shadowed = self.work_path(anchor, rel).is_some_and(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_dir()));
        if !shadowed {
            let entries = overlay::base_entries(&Cached(catalog), root, rel, &marks).map_err(|e| errno(&e))?;
            let listed: Vec<export::Listed> = entries.iter().map(|(name, (cid, size))| export::Listed { name: name.clone(), cid: cid.clone(), size: *size }).collect();
            self.note_sizes(&listed);
            names.extend(entries.into_keys());
        }
        if let Some(path) = self.work_path(anchor, rel)
            && let Ok(dir) = std::fs::read_dir(path)
        {
            for entry in dir.flatten() {
                names.insert(entry.file_name().as_bytes().to_vec());
            }
        }
        Ok(names.into_iter().map(|name| {
            let child = rel.join(OsStr::from_bytes(&name));
            (name, Inode::Path(anchor.clone(), child, via.clone()))
        }).collect())
    }

    fn attr_of(&self, ino: u64, kind: &Kind) -> FileAttr {
        self.attr_with(ino, kind, false)
    }

    /// Attributes, writable ones if `writable`: a file's mode and mtime, and
    /// a directory's mtime, as it says them or its import did, else 0644 and
    /// 1970, as no one knows when, and without its write bits if it's not
    /// writable.
    fn attr_with(&self, ino: u64, kind: &Kind, writable: bool) -> FileAttr {
        let unwritable = if writable { 0 } else { 0o222 };
        let (kind, size, perm, nlink, time) = match kind {
            Kind::File(size, meta) => (FileType::RegularFile, *size, meta.mode_or_default() & !unwritable, 1, meta.time()),
            Kind::Directory(meta) => (FileType::Directory, 0, 0o755 & !unwritable, 2, meta.time()),
            Kind::Symlink(target) => (FileType::Symlink, u64::try_from(target.len()).unwrap_or(u64::MAX), 0o777, 1, None),
        };
        let time = time.unwrap_or(SystemTime::UNIX_EPOCH);
        FileAttr {
            ino: INodeNo(ino),
            size,
            blocks: size.div_ceil(512),
            atime: time,
            mtime: time,
            ctime: time,
            crtime: time,
            kind,
            perm: u16::try_from(perm & 0o7777).unwrap_or(0o644),
            nlink,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    /// What an inode is, for its extended attributes: the block, if it's
    /// one yet (not while it's only in the work directory), and the anchor
    /// it's the top of, if any.
    fn described(&self, catalog: &Catalog, ino: u64) -> Result<(Option<Link>, Option<Link>), Errno> {
        Ok(match self.inode(ino)? {
            Inode::Root => match Self::root(catalog)? {
                Some(root) => (Self::anchor_root(catalog, &root)?, Some(root)),
                None => (None, None),
            },
            Inode::Node(cid, _) => (Some(cid), None),
            Inode::Path(anchor, rel, _) => {
                let block = match self.at(catalog, &anchor, &rel)? {
                    Some(At::Base(cid, _)) => Some(cid),
                    // What's in the work directory is what it was committed
                    // as, if it's still just that: a file unchanged since
                    // and not open to write, a directory once nothing of
                    // its anchor waits to be
                    Some(At::Work(meta)) if meta.is_dir() => {
                        if self.committer.is_settled(&anchor) { Self::base_at(catalog, &anchor, &rel)?.map(|(cid, _)| cid) } else { None }
                    },
                    Some(At::Work(meta)) => self.committed_as(catalog, &anchor, &rel, &meta)?.map(|(cid, _)| cid),
                    None => None,
                };
                (block, rel.as_os_str().is_empty().then_some(anchor))
            },
            _ => (None, None),
        })
    }

    /// The tags of what an inode is (see `XATTR_TAGS`), by the names
    /// they're shown with, a tag that's no name by its CID, and what each
    /// tags.
    fn tags_of(&self, catalog: &Catalog, ino: u64) -> Result<(Option<Link>, BTreeMap<String, Link>), Errno> {
        let (block, anchor) = self.described(catalog, ino)?;
        let Some(target) = anchor.or(block) else {
            return Ok((None, BTreeMap::new()));
        };
        let Some(claims) = catalog.claims() else {
            return Ok((Some(target), BTreeMap::new()));
        };
        let tags = claims.tags(target.multihash()).map_err(store_errno)?;
        Ok((Some(target), tags.into_iter().map(|tag| (crate::claim::tag_name(&tag).map_or_else(|| tag.to_string(), str::to_owned), tag)).collect()))
    }

    /// What's said of what an inode is, by attribute, each as its latest
    /// says: of the anchor, at an anchor's top, else of the block.
    fn said_of(&self, catalog: &Catalog, ino: u64) -> Result<BTreeMap<String, crate::claim::Value>, Errno> {
        let (block, anchor) = self.described(catalog, ino)?;
        let Some(target) = anchor.or(block) else {
            return Ok(BTreeMap::new());
        };
        let said = catalog.attrs_of(target.multihash()).map_err(store_errno)?;
        Ok(said.into_iter().filter_map(|(name, heads)| Some((name, heads.into_iter().next()?.1.value()?.clone()))).collect())
    }

    /// An extended attribute's value: what's worked out of the inode (see
    /// `XATTR_CID`, `XATTR_ANCHOR` and `XATTR_TAGS`), or said of it.
    pub fn xattr(&self, ino: u64, name: &OsStr) -> Result<Vec<u8>, Errno> {
        let catalog = self.catalog()?;
        let said = match name.to_str() {
            Some(XATTR_CID) => self.described(&catalog, ino)?.0.map(|block| block.to_string()),
            Some(XATTR_ANCHOR) => self.described(&catalog, ino)?.1.map(|anchor| anchor.to_string()),
            Some(XATTR_TAGS) => Some(self.tags_of(&catalog, ino)?.1.into_keys().collect::<Vec<_>>().join(",")).filter(|tags| !tags.is_empty()),
            Some(name) => {
                let Some(name) = name.strip_prefix(XATTR_USER) else {
                    return Err(Errno::ENODATA);
                };
                return match self.said_of(&catalog, ino)?.remove(name) {
                    Some(crate::claim::Value::Bytes(bytes)) => Ok(bytes),
                    Some(value) => Ok(value.to_string().into_bytes()),
                    None => Err(Errno::ENODATA),
                };
            },
            None => None,
        };
        said.map(String::into_bytes).ok_or(Errno::ENODATA)
    }

    /// The names of an inode's extended attributes, each ended by a 0.
    pub fn xattr_names(&self, ino: u64) -> Result<Vec<u8>, Errno> {
        let mut names = Vec::new();
        for name in [XATTR_CID, XATTR_ANCHOR, XATTR_TAGS] {
            if self.xattr(ino, OsStr::new(name)).is_ok() {
                names.extend_from_slice(name.as_bytes());
                names.push(0);
            }
        }
        for name in self.said_of(&*self.catalog()?, ino)?.into_keys() {
            names.extend_from_slice(XATTR_USER.as_bytes());
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        Ok(names)
    }

    /// Set an extended attribute of what an inode is, in a writable mount:
    /// its tags (`XATTR_TAGS`) to these, tagging and untagging it, or any
    /// other by saying so. Those under `user.hk.` are only worked out.
    pub fn set_xattr(&self, ino: u64, name: &OsStr, value: &[u8]) -> Result<(), Errno> {
        if name.to_str() != Some(XATTR_TAGS) {
            let value = std::str::from_utf8(value).map_or_else(|_| crate::claim::Value::Bytes(value.to_vec()), |text| crate::claim::Value::Text(text.to_owned()));
            return self.say(ino, name, Some(value));
        }
        if self.work.is_none() {
            return Err(Errno::EROFS);
        }
        let wanted: BTreeSet<&str> = crate::claim::tag_names(std::str::from_utf8(value).map_err(|_| Errno::EINVAL)?).into_iter().collect();
        let _writing = self.writing();
        let catalog = self.catalog()?;
        let (target, tags) = self.tags_of(&catalog, ino)?;
        let target = target.ok_or(Errno::ENOTSUP)?;
        for (shown, tag) in &tags {
            if !wanted.contains(shown.as_str()) {
                catalog.untag(&target, tag).map_err(store_errno)?;
            }
        }
        for name in wanted.into_iter().filter(|name| !tags.contains_key(*name)) {
            let tag = crate::claim::tag(name).ok_or(Errno::EINVAL)?;
            catalog.tag(&target, &tag).map_err(store_errno)?;
        }
        Ok(())
    }

    /// Remove an extended attribute: of the tags, untagging every one.
    pub fn remove_xattr(&self, ino: u64, name: &OsStr) -> Result<(), Errno> {
        if self.xattr(ino, name).is_err() {
            return Err(Errno::ENODATA);
        }
        if name.to_str() == Some(XATTR_TAGS) { self.set_xattr(ino, name, b"") } else { self.say(ino, name, None) }
    }

    /// Say an attribute of what an inode is, or take it away.
    fn say(&self, ino: u64, name: &OsStr, value: Option<crate::claim::Value>) -> Result<(), Errno> {
        let name = name.to_str().and_then(|name| name.strip_prefix(XATTR_USER)).ok_or(Errno::ENOTSUP)?;
        if name.starts_with(crate::claim::Attr::WORKED_OUT) {
            return Err(Errno::EPERM);
        }
        if self.work.is_none() {
            return Err(Errno::EROFS);
        }
        let _writing = self.writing();
        let catalog = self.catalog()?;
        let (block, anchor) = self.described(&catalog, ino)?;
        catalog.set_attr(&anchor.or(block).ok_or(Errno::ENOTSUP)?, name, value).map(drop).map_err(store_errno)
    }

    /// An inode's attributes.
    pub fn attr(&self, ino: u64) -> Result<FileAttr, Errno> {
        let inode = self.inode(ino)?;
        if let Inode::Served(..) = &inode {
            return self.served_attr(ino);
        }
        let kind = self.kind(&*self.catalog()?, &inode)?;
        Ok(Self::dated(self.attr_with(ino, &kind, self.writes(&inode)), &kind, self.set_when(&inode)))
    }

    /// When a version in a `name@@/` was set.
    fn set_when(&self, inode: &Inode) -> Option<SystemTime> {
        let Inode::Node(_, Some(via)) = inode else {
            return None;
        };
        self.set_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(via).copied()
    }

    /// Attributes changed at this time, if it's said: its ctime, and its
    /// others too unless it says its own mtime.
    fn dated(attr: FileAttr, kind: &Kind, when: Option<SystemTime>) -> FileAttr {
        let Some(when) = when else {
            return attr;
        };
        if let Kind::File(_, meta) | Kind::Directory(meta) = kind
            && meta.time().is_some()
        {
            return FileAttr { ctime: when, ..attr };
        }
        FileAttr { atime: when, mtime: when, ctime: when, crtime: when, ..attr }
    }

    /// Note when each of these versions in the `name@@/` of this inode
    /// number was set.
    fn note_set(&self, dir: u64, versions: &[crate::fs::Numbered]) {
        let mut set_at = self.set_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for version in versions {
            if let Some(when) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(version.at)) {
                set_at.insert((dir, version.name.clone().into_bytes()), when);
            }
        }
    }

    /// Whether an inode can be written to.
    const fn writes(&self, inode: &Inode) -> bool {
        matches!(inode, Inode::Served(..)) || self.work.is_some() && matches!(inode, Inode::Root | Inode::Path(..) | Inode::Loose(_))
    }

    /// What a name in a directory is, as it's shown there.
    pub fn resolve(&self, parent: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        self.resolve_with(parent, name, true)
    }

    /// What a name in a directory is, as it's kept: a link to an anchor a
    /// link.
    fn resolve_kept(&self, parent: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        self.resolve_with(parent, name, false)
    }

    /// What a name in a directory is, or if there's nothing of that name
    /// and it ends in `@^`, the directories what it names is in (see
    /// `parents`), or in `@` and perhaps a view's name, that (see `views`).
    fn resolve_with(&self, parent: u64, name: &OsStr, place: bool) -> Result<FileAttr, Errno> {
        let here = match self.inode(parent)? {
            view @ (Inode::Views(..) | Inode::View(..)) => self.in_view(view, name),
            _ => self.resolve_here(parent, name, place),
        };
        match here {
            Err(Errno::ENOENT) if name.as_bytes().ends_with(parents::PARENTS) => self.parents_named(parent, name).map_err(|_| Errno::ENOENT),
            Err(Errno::ENOENT) => self.job_named(parent, name).or_else(|_| self.filtered_named(parent, name)).or_else(|_| self.views_named(parent, name)),
            resolved => resolved,
        }
    }

    fn resolve_here(&self, parent: u64, name: &OsStr, place: bool) -> Result<FileAttr, Errno> {
        let dir = parent;
        let parent = self.inode(parent)?;
        if let Inode::Served(anchor, service, rel, via) = parent {
            return self.served_resolve(anchor, service, rel.join(name), via);
        }
        let catalog = self.catalog()?;
        let cid = |name: &OsStr| name.to_str().and_then(|name| name.parse::<Link>().ok()).ok_or(Errno::ENOENT);
        // What a path of an anchor is, as it's kept, once it's looked up to
        // see it's there, so it's not looked up again
        let mut known = None;
        let parent = match parent {
            Inode::Root => {
                if let Some(&(_, ino)) = TOP.iter().find(|(top, _)| OsStr::new(top) == name) {
                    return Ok(self.attr_of(ino, &Kind::Directory(Meta::default())));
                }
                Inode::Path(Self::root(&catalog)?.ok_or(Errno::ENOENT)?, PathBuf::new(), Some((ROOT, Vec::new())))
            },
            parent => parent,
        };
        let inode = match parent {
            Inode::Root => return Err(Errno::ENOENT),
            // A CID by its short name is a link to it in full
            Inode::Cids if cid(name).is_err() => Self::short_pointer(&catalog, name, false)?,
            Inode::Cids => {
                let cid = cid(name)?;
                if !self.reachable(&catalog, &cid)? {
                    return Err(Errno::ENOENT);
                }
                Inode::Node(cid, None)
            },
            Inode::Anchors => match cid(name).ok().filter(crate::claim::is_anchor).map(|anchor| Ok::<_, Errno>((Self::anchor_root(&catalog, &anchor)?, anchor))).transpose()? {
                // One that's nothing yet is an empty directory
                Some((_, anchor)) if let Some(service) = self.served.route(&catalog, &anchor)? => {
                    drop(catalog);
                    return self.served_resolve(anchor, service, PathBuf::new(), None);
                },
                Some((value, anchor)) => {
                    if let Some(value) = value
                        && !self.reachable(&catalog, &value)?
                    {
                        return Err(Errno::ENOENT);
                    }
                    Inode::Path(anchor, PathBuf::new(), None)
                },
                _ if self.loose_path(name.as_bytes()).is_some_and(|path| path.exists()) => Inode::Loose(name.as_bytes().to_vec()),
                _ => match name.as_bytes().strip_suffix(VERSIONS) {
                    Some(named) => {
                        let anchor = cid(OsStr::from_bytes(named)).ok().filter(crate::claim::is_anchor).ok_or(Errno::ENOENT)?;
                        self.versions_of(&catalog, (anchor, PathBuf::new()), (dir, name))?
                    },
                    None => Self::short_pointer(&catalog, name, true)?,
                },
            },
            // A machine that keeps no machine anchor isn't there
            Inode::Machines => match name.to_str().map(|name| crate::machine::named(&catalog, name)).transpose().map_err(store_errno)?.flatten() {
                Some(key) => {
                    let machine = crate::machine::anchor(&key, "").map_err(|e| errno(&e))?;
                    Self::anchor_root(&catalog, &machine)?.ok_or(Errno::ENOENT)?;
                    Inode::Path(machine, PathBuf::new(), Some((5, name.as_bytes().to_vec())))
                },
                None => return Err(Errno::ENOENT),
            },
            Inode::Loose(_) | Inode::Pointer(_) => return Err(Errno::ENOTDIR),
            Inode::Served(..) | Inode::Views(..) | Inode::View(..) => return Err(Errno::EIO),
            Inode::Parents(block, _) => self.parent_entry(&catalog, dir, &block, name)?,
            Inode::Path(anchor, rel, via) => {
                let (inode, kind) = self.path_named(&catalog, (anchor, rel, via), (dir, name))?;
                known = kind;
                inode
            },
            Inode::Versions(anchor, rel, _) => {
                let (inode, kind) = self.version_named(&catalog, (&anchor, &rel), (dir, name))?;
                known = kind;
                inode
            },
            Inode::Tags => Self::tag_named(&catalog, name)?,
            Inode::Tag(tag) => self.tagged_named(&catalog, &tag, name)?,
            Inode::Job(job, part, _) => self.job_entry(&catalog, dir, (&job, part), name)?,
            Inode::Node(dir, _) => {
                let entries = export::list(&*catalog, &dir).map_err(|e| errno(&e))?;
                self.note_sizes(&entries);
                let entry = entries.into_iter().find(|entry| entry.name.as_slice() == name.as_bytes()).ok_or(Errno::ENOENT)?;
                Inode::Node(entry.cid, None)
            },
        };
        let kind = match known {
            Some(kind) => kind,
            None => self.kind_kept(&catalog, &inode)?,
        };
        let (inode, kind) = if place {
            let (inode, kind) = self.placed_as(&catalog, (dir, name.as_bytes()), inode, kind, false)?;
            (self.unless_tagged(&catalog, dir, name.as_bytes(), inode)?, kind)
        } else {
            let shown = match kind {
                Kind::Symlink(target) => Kind::Symlink(self.shown(target)),
                kind => kind,
            };
            (inode, shown)
        };
        drop(catalog);
        let (writable, when) = (self.writes(&inode), self.set_when(&inode));
        let ino = self.inodes().of(inode);
        Ok(Self::dated(self.attr_with(ino, &kind, writable), &kind, when))
    }

    /// A directory's entries, but `.` and `..`.
    pub fn list(&self, ino: u64) -> Result<Vec<Entry>, Errno> {
        let inode = self.inode(ino)?;
        if let Inode::Served(..) = inode {
            return self.served_list(ino);
        }
        if let Inode::Views(..) | Inode::View(..) = inode {
            return self.view_list(inode);
        }
        let catalog = self.catalog()?;
        let with_kinds = |names: Vec<(Vec<u8>, Inode)>| -> Result<Vec<(Vec<u8>, Inode, Kind)>, Errno> {
            names.into_iter().map(|(name, inode)| {
                let (inode, kind) = self.placed(&catalog, ino, &name, inode)?;
                Ok((name, inode, kind))
            }).collect()
        };
        let children = match inode {
            Inode::Root => {
                let mut top: Vec<_> = TOP.iter().map(|&(name, _)| (name.as_bytes().to_vec(), Inode::Root, Kind::Directory(Meta::default()))).collect();
                if let Some(root) = Self::root(&catalog)? {
                    let named = self.overlay_entries(&catalog, &root, Path::new(""), &Some((ROOT, Vec::new())))?;
                    top.extend(with_kinds(named.into_iter().filter(|(name, _)| !TOP.iter().any(|(top, _)| top.as_bytes() == name)).collect())?);
                }
                top
            },
            // Every CID is in it, so none are listed
            Inode::Cids => Vec::new(),
            Inode::Anchors => {
                let anchors = catalog.claims().map(crate::store::ClaimStore::anchors).transpose().map_err(store_errno)?.unwrap_or_default();
                let mut found = Vec::new();
                for (anchor, value) in anchors {
                    if self.reachable(&catalog, &value)? {
                        found.push((anchor.to_string().into_bytes(), Inode::Path(anchor, PathBuf::new(), None)));
                    }
                }
                found.extend(self.loose().into_iter().map(|name| (name.clone(), Inode::Loose(name))));
                with_kinds(found)?
            },
            Inode::Machines => {
                let machines = crate::machine::anchors(&catalog).map_err(store_errno)?;
                with_kinds(machines.into_iter().map(|(name, machine)| (name.clone().into_bytes(), Inode::Path(machine, PathBuf::new(), Some((5, name.into_bytes()))))).collect())?
            },
            Inode::Tags => {
                let tags = catalog.claims().map(crate::store::ClaimStore::all_tags).transpose().map_err(store_errno)?.unwrap_or_default();
                tags.into_iter()
                    .map(|tag| {
                        // By its name, written as a file's can be, else its CID
                        let (shown, name) = crate::claim::tag_name(&tag).and_then(|name| Some((crate::tags::shown(name)?, name.to_owned()))).unwrap_or_else(|| (tag.to_string(), tag.to_string()));
                        (shown.into_bytes(), Inode::Tag(name), Kind::Directory(Meta::default()))
                    })
                    .collect()
            },
            Inode::Tag(tag) => {
                let entries = self.tag_entries(&catalog, &tag)?;
                with_kinds(entries.iter().map(|(name, block)| (name.clone(), Inode::Node(block.clone(), None))).collect())?
            },
            Inode::Node(dir, _) => {
                let entries = export::list(&*catalog, &dir).map_err(|e| errno(&e))?;
                self.note_sizes(&entries);
                with_kinds(entries.into_iter().map(|entry| (entry.name, Inode::Node(entry.cid, None))).collect())?
            },
            Inode::Path(anchor, rel, via) => {
                let entries = self.overlay_entries(&catalog, &anchor, &rel, &via)?;
                self.without_tagged(&catalog, ino, self.with_job_folders(&catalog, (ino, &anchor, &rel), with_kinds(entries)?)?)?
            },
            Inode::Job(job, part, _) => with_kinds(self.job_entries(&catalog, ino, &job, part)?)?,
            // By number: what's counted back from now is only looked up
            Inode::Versions(anchor, rel, _) => {
                let versions = crate::fs::numbered(&crate::fs::log(&catalog, &anchor, &rel).map_err(store_errno)?);
                self.note_sizes(&versions.iter().map(|version| export::Listed { name: version.name.clone().into_bytes(), cid: version.cid.clone(), size: version.size }).collect::<Vec<_>>());
                self.note_set(ino, &versions);
                with_kinds(versions.into_iter().map(|version| (version.name.clone().into_bytes(), Inode::Node(version.cid, Some((ino, version.name.into_bytes()))))).collect())?
            },
            Inode::Parents(block, _) => {
                let parents = self.parents_of(&catalog, ino, &block)?;
                parents.iter().map(|(name, target)| (name.clone(), Inode::Pointer(target.clone()), Kind::Symlink(target.clone()))).collect()
            },
            Inode::Loose(_) | Inode::Pointer(_) => return Err(Errno::ENOTDIR),
            Inode::Served(..) | Inode::Views(..) | Inode::View(..) => return Err(Errno::EIO),
        };
        drop(catalog);
        let mut inodes = self.inodes();
        Ok(children
            .into_iter()
            .map(|(name, inode, kind)| {
                let ino = match inode {
                    Inode::Root => TOP.iter().find(|(top, _)| top.as_bytes() == name).map_or(1, |&(_, ino)| ino),
                    inode => inodes.of(inode),
                };
                let kind = match kind {
                    Kind::File(..) => FileType::RegularFile,
                    Kind::Directory(_) => FileType::Directory,
                    Kind::Symlink(_) => FileType::Symlink,
                };
                (name, ino, kind)
            })
            .collect())
    }

    /// Up to `size` bytes of a file from `offset`.
    pub fn read(&self, ino: u64, offset: u64, size: usize) -> Result<Vec<u8>, Errno> {
        match self.inode(ino)? {
            Inode::Node(cid, _) => {
                let catalog = self.catalog()?;
                export::read_at(&*catalog, &cid, offset, size).map_err(|e| errno(&e))
            },
            Inode::View(source, inside, path, _) => {
                let catalog = self.catalog()?;
                self.viewed.read(&Cached(&catalog), &source.within(inside, path), offset, size).map_err(|e| errno(&e))
            },
            Inode::Loose(name) => {
                let file = std::fs::File::open(self.loose_path(&name).ok_or(Errno::ENOENT)?).map_err(|e| errno(&e))?;
                read_file(&file, offset, size)
            },
            Inode::Path(anchor, rel, _) => {
                let catalog = self.catalog()?;
                match self.at(&catalog, &anchor, &rel)?.ok_or(Errno::ENOENT)? {
                    At::Work(meta) if meta.is_dir() => Err(Errno::EISDIR),
                    At::Work(_) => {
                        self.filler.fill(&catalog, &anchor, &rel, offset, size, None).map_err(|e| errno(&e))?;
                        let file = std::fs::File::open(self.work_path(&anchor, &rel).ok_or(Errno::ENOENT)?).map_err(|e| errno(&e))?;
                        read_file(&file, offset, size)
                    },
                    At::Base(cid, _) => export::read_at(&*catalog, &cid, offset, size).map_err(|e| errno(&e)),
                }
            },
            _ => Err(Errno::EISDIR),
        }
    }

    /// Where a symlink points.
    pub fn link(&self, ino: u64) -> Result<Vec<u8>, Errno> {
        let inode = self.inode(ino)?;
        match self.kind(&*self.catalog()?, &inode)? {
            Kind::Symlink(target) => Ok(target),
            _ => Err(Errno::EINVAL),
        }
    }
}

impl Drop for Soup {
    fn drop(&mut self) {
        // Only this thread's; the filesystem's thread ends with it
        let _ = CATALOGS.try_with(|catalogs| catalogs.borrow_mut().remove(&self.id));
    }
}

/// Answer for an extended attribute, or the names of them: its size
/// alone if asked with no room, else it, if it fits.
fn reply_xattr(reply: ReplyXattr, size: u32, value: &[u8]) {
    let Ok(len) = u32::try_from(value.len()) else {
        return reply.error(Errno::E2BIG);
    };
    if size == 0 {
        reply.size(len);
    } else if len > size {
        reply.error(Errno::ERANGE);
    } else {
        reply.data(value);
    }
}

/// A request being answered, timed: a slow one's tallied, with what it
/// was of (see `doing::tally`).
struct Timed<'a> {
    soup: &'a Soup,
    kind: &'static str,
    ino: u64,
    name: Option<&'a OsStr>,
    since: std::time::Instant,
}

impl Soup {
    fn request_timed<'a>(&'a self, kind: &'static str, ino: u64, name: Option<&'a OsStr>) -> Timed<'a> {
        Timed { soup: self, kind, ino, name, since: std::time::Instant::now() }
    }

    /// What an inode is, for people, as a log says it.
    fn for_log(&self, ino: u64) -> String {
        match self.inode(ino) {
            Ok(Inode::Path(anchor, rel, _) | Inode::Versions(anchor, rel, _)) => format!("anchors/{anchor}/{}", rel.display()),
            Ok(Inode::Node(cid, _)) => format!("cid/{cid}"),
            Ok(Inode::Tag(tag)) => format!("tags/{tag}"),
            Ok(Inode::Job(job, ..)) => format!("jobs/{job}"),
            Ok(Inode::Root) => "the top".to_owned(),
            Ok(Inode::Cids) => "cid/".to_owned(),
            Ok(Inode::Anchors) => "anchors/".to_owned(),
            Ok(Inode::Tags) => "tags/".to_owned(),
            Ok(Inode::Machines) => "machines/".to_owned(),
            Ok(Inode::Loose(name)) => format!("anchors/{}", String::from_utf8_lossy(&name)),
            Ok(Inode::Served(anchor, _, rel, _)) => format!("anchors/{anchor}/{} (served)", rel.display()),
            Ok(Inode::Parents(block, _)) => format!("{block}@^"),
            Ok(Inode::Pointer(target)) => String::from_utf8_lossy(&target).into_owned(),
            Ok(Inode::Views(..) | Inode::View(..)) => format!("a view (inode {ino})"),
            Err(_) => format!("inode {ino}"),
        }
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        crate::doing::tally(self.kind, self.since.elapsed(), || match self.name {
            Some(name) => format!("{} in {}", name.to_string_lossy(), self.soup.for_log(self.ino)),
            None => self.soup.for_log(self.ino),
        });
    }
}

impl Filesystem for Soup {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let _timed = self.request_timed("lookup", parent.0, Some(name));
        if let Some(ctx) = self.served_ctx_for(parent.0) {
            let name = name.to_owned();
            self.pool.run(move || match ctx.lookup(parent.0, &name) {
                Ok(attr) => reply.entry(&Duration::ZERO, &attr, Generation(0)),
                Err(e) => reply.error(e),
            });
            return;
        }
        match self.resolve(parent.0, name) {
            Ok(attr) => reply.entry(&self.ttl(attr.ino.0), &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let _timed = self.request_timed("getattr", ino.0, None);
        if let Some(ctx) = self.served_ctx_for(ino.0) {
            self.pool.run(move || match ctx.attr(ino.0) {
                Ok(attr) => reply.attr(&Duration::ZERO, &attr),
                Err(e) => reply.error(e),
            });
            return;
        }
        match self.attr(ino.0) {
            Ok(attr) => reply.attr(&self.ttl(ino.0), &attr),
            Err(e) => reply.error(e),
        }
    }

    fn getxattr(&self, _req: &Request, ino: INodeNo, name: &OsStr, size: u32, reply: ReplyXattr) {
        let _timed = self.request_timed("getxattr", ino.0, None);
        if self.served_ctx_for(ino.0).is_some() {
            return reply.error(Errno::ENODATA);
        }
        match self.xattr(ino.0, name) {
            Ok(value) => reply_xattr(reply, size, &value),
            Err(e) => reply.error(e),
        }
    }

    fn listxattr(&self, _req: &Request, ino: INodeNo, size: u32, reply: ReplyXattr) {
        let _timed = self.request_timed("listxattr", ino.0, None);
        if self.served_ctx_for(ino.0).is_some() {
            return reply_xattr(reply, size, &[]);
        }
        match self.xattr_names(ino.0) {
            Ok(names) => reply_xattr(reply, size, &names),
            Err(e) => reply.error(e),
        }
    }

    fn setxattr(&self, _req: &Request, ino: INodeNo, name: &OsStr, value: &[u8], _flags: i32, _position: u32, reply: ReplyEmpty) {
        if self.served_ctx_for(ino.0).is_some() {
            return reply.error(Errno::ENOTSUP);
        }
        match self.set_xattr(ino.0, name, value) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn removexattr(&self, _req: &Request, ino: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        if self.served_ctx_for(ino.0).is_some() {
            return reply.error(Errno::ENODATA);
        }
        match self.remove_xattr(ino.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        let _timed = self.request_timed("readlink", ino.0, None);
        if let Some(ctx) = self.served_ctx_for(ino.0) {
            self.pool.run(move || match ctx.readlink(ino.0) {
                Ok(target) => reply.data(&target),
                Err(e) => reply.error(e),
            });
            return;
        }
        match self.link(ino.0) {
            Ok(target) => reply.data(&target),
            Err(e) => reply.error(e),
        }
    }

    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // Looked up at once, as one lookup may be fetching. Changes aren't,
        // so what the kernel makes of this is only what `writing` says too
        if let Err(unsupported) = config.add_capabilities(fuser::InitFlags::FUSE_PARALLEL_DIROPS) {
            eprintln!("the kernel lacks {unsupported:?}: looking up one at a time in each directory");
        }
        self.start();
        Ok(())
    }

    fn destroy(&mut self) {
        self.finish();
    }

    fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        let _timed = self.request_timed("open", ino.0, None);
        // What's served is read as it is, never from the kernel's cache
        if let Some(ctx) = self.served_ctx_for(ino.0) {
            self.pool.run(move || match ctx.open(ino.0, flags.0) {
                Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::FOPEN_DIRECT_IO),
                Err(e) => reply.error(e),
            });
            return;
        }
        let write = flags.0 & libc::O_ACCMODE != libc::O_RDONLY;
        let _writing = write.then(|| self.writing());
        let opened = self.open(ino.0, write, write && flags.0 & libc::O_TRUNC != 0);
        if let Ok(fh) = opened {
            self.saw_opened(req.pid(), ino.0, fh, flags.0);
        }
        match opened {
            // Opened through what's been replaced, it reads what replaced it,
            // which mustn't go in that's cache among what it was
            Ok(fh) if !self.inodes().is_current(ino.0) => reply.opened(FileHandle(fh), FopenFlags::FOPEN_DIRECT_IO),
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(e),
        }
    }

    fn read(&self, _req: &Request, ino: INodeNo, fh: FileHandle, offset: u64, size: u32, _flags: OpenFlags, _lock: Option<LockOwner>, reply: ReplyData) {
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        if self.served.holds(fh.0) {
            let servers = Arc::clone(&self.served);
            self.pool.run(move || match servers.read(fh.0, offset, size).unwrap_or(Err(Errno::EBADF)) {
                Ok(data) => reply.data(&data),
                Err(e) => reply.error(e),
            });
            return;
        }
        match self.read_handle(fh.0, offset, size).unwrap_or_else(|| self.read(ino.0, offset, size)) {
            Ok(data) => reply.data(&data),
            Err(e) => reply.error(e),
        }
    }

    fn write(&self, req: &Request, _ino: INodeNo, fh: FileHandle, offset: u64, data: &[u8], _write_flags: WriteFlags, _flags: OpenFlags, _lock: Option<LockOwner>, reply: ReplyWrite) {
        if self.served.holds(fh.0) {
            let (servers, data) = (Arc::clone(&self.served), data.to_vec());
            self.pool.run(move || match servers.write(fh.0, offset, &data).unwrap_or(Err(Errno::EBADF)) {
                Ok(n) => reply.written(u32::try_from(n).unwrap_or(u32::MAX)),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.write(fh.0, offset, data) {
            Ok(n) => {
                self.watching.wrote(fh.0, req.pid());
                reply.written(u32::try_from(n).unwrap_or(u32::MAX));
            },
            Err(e) => reply.error(e),
        }
    }

    fn copy_file_range(&self, req: &Request, ino_in: INodeNo, fh_in: FileHandle, offset_in: u64, _ino_out: INodeNo, fh_out: FileHandle, offset_out: u64, len: u64, _flags: CopyFileRangeFlags, reply: ReplyWrite) {
        // What a server holds is copied as it's read and written, by `cp`
        if self.served.holds(fh_in.0) || self.served.holds(fh_out.0) {
            reply.error(Errno::EXDEV);
            return;
        }
        let _writing = self.writing();
        match self.copy_range((ino_in.0, fh_in.0, offset_in), (fh_out.0, offset_out), len) {
            Ok(n) => {
                self.watching.wrote(fh_out.0, req.pid());
                reply.written(u32::try_from(n).unwrap_or(u32::MAX));
            },
            Err(e) => reply.error(e),
        }
    }

    fn release(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _flags: OpenFlags, _lock: Option<LockOwner>, _flush: bool, reply: ReplyEmpty) {
        if self.served.holds(fh.0) {
            let servers = Arc::clone(&self.served);
            self.pool.run(move || {
                servers.release(fh.0);
                reply.ok();
            });
            return;
        }
        let _writing = self.is_writable(fh.0).then(|| self.writing());
        self.release(fh.0);
        self.watching.closed(fh.0);
        reply.ok();
    }

    fn flush(&self, _req: &Request, _ino: INodeNo, _fh: FileHandle, _lock: LockOwner, reply: ReplyEmpty) {
        reply.ok();
    }

    fn fsync(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, datasync: bool, reply: ReplyEmpty) {
        if self.served.holds(fh.0) {
            let servers = Arc::clone(&self.served);
            self.pool.run(move || match servers.fsync(fh.0, datasync).unwrap_or(Err(Errno::EBADF)) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.fsync(fh.0, datasync) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn create(&self, req: &Request, parent: INodeNo, name: &OsStr, mode: u32, umask: u32, flags: i32, reply: ReplyCreate) {
        if let Some(ctx) = self.served_ctx_for(parent.0) {
            let name = name.to_owned();
            self.pool.run(move || match ctx.create(parent.0, &name, flags, mode & !umask) {
                Ok((attr, fh)) => reply.created(&Duration::ZERO, &attr, Generation(0), FileHandle(fh), FopenFlags::FOPEN_DIRECT_IO),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.create_with(parent.0, name, mode & !umask) {
            Ok((attr, fh)) => {
                self.saw_made(req.pid(), fh);
                reply.created(&TTL, &attr, Generation(0), FileHandle(fh), FopenFlags::empty());
            },
            Err(e) => reply.error(e),
        }
    }

    fn mkdir(&self, req: &Request, parent: INodeNo, name: &OsStr, mode: u32, umask: u32, reply: ReplyEntry) {
        if let Some(ctx) = self.served_ctx_for(parent.0) {
            let name = name.to_owned();
            self.pool.run(move || match ctx.mkdir(parent.0, &name, mode & !umask) {
                Ok(attr) => reply.entry(&Duration::ZERO, &attr, Generation(0)),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.mkdir_by(parent.0, name, rules::app_of(req.pid()).as_deref()) {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn symlink(&self, _req: &Request, parent: INodeNo, link_name: &OsStr, target: &Path, reply: ReplyEntry) {
        if let Some(ctx) = self.served_ctx_for(parent.0) {
            let (name, target) = (link_name.to_owned(), target.to_owned());
            self.pool.run(move || match ctx.symlink(parent.0, &name, &target) {
                Ok(attr) => reply.entry(&Duration::ZERO, &attr, Generation(0)),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.symlink(parent.0, link_name, target) {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn link(&self, _req: &Request, ino: INodeNo, newparent: INodeNo, newname: &OsStr, reply: ReplyEntry) {
        // Served anchors take no hard links yet
        if self.is_served(ino.0) || self.is_served(newparent.0) {
            reply.error(Errno::EPERM);
            return;
        }
        let _writing = self.writing();
        match self.hard_link(ino.0, newparent.0, newname) {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn unlink(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        write::asked_by(req.pid());
        if let Some(ctx) = self.served_ctx_for(parent.0) {
            let name = name.to_owned();
            self.pool.run(move || match ctx.unlink(parent.0, &name, false) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.unlink(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn rmdir(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        write::asked_by(req.pid());
        if let Some(ctx) = self.served_ctx_for(parent.0) {
            let name = name.to_owned();
            self.pool.run(move || match ctx.unlink(parent.0, &name, true) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        match self.rmdir(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn rename(&self, req: &Request, parent: INodeNo, name: &OsStr, newparent: INodeNo, newname: &OsStr, flags: RenameFlags, reply: ReplyEmpty) {
        write::asked_by(req.pid());
        if flags.contains(RenameFlags::RENAME_EXCHANGE) {
            reply.error(Errno::EINVAL);
            return;
        }
        if self.is_served(parent.0) || self.is_served(newparent.0) {
            let (ctx, name, newname) = (self.served_ctx(), name.to_owned(), newname.to_owned());
            self.pool.run(move || match ctx.rename(parent.0, &name, newparent.0, &newname) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            });
            return;
        }
        let _writing = self.writing();
        let moving = self.sees_moving(req.pid(), (parent.0, name), (newparent.0, newname));
        match self.rename(parent.0, name, newparent.0, newname, flags.contains(RenameFlags::RENAME_NOREPLACE)) {
            Ok(()) => {
                if let Some((asker, moved)) = moving {
                    asker.note(moved);
                }
                reply.ok();
            },
            Err(e) => reply.error(e),
        }
    }

    // A file's size, mode and mtime are kept; owners, other times and a
    // directory's mode aren't
    #[allow(clippy::too_many_arguments, reason = "the trait's")]
    fn setattr(
        &self,
        req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        if let Some(ctx) = self.served_ctx_for(ino.0) {
            let attr = served::set_attr(mode, size, atime, mtime);
            self.pool.run(move || match ctx.setattr(ino.0, attr) {
                Ok(attr) => reply.attr(&Duration::ZERO, &attr),
                Err(e) => reply.error(e),
            });
            return;
        }
        let writing = (size.is_some() || mode.is_some() || mtime.is_some()).then(|| self.writing());
        if let Some(size) = size
            && let Err(e) = self.truncate(ino.0, fh.map(|fh| fh.0), size)
        {
            reply.error(e);
            return;
        }
        if size == Some(0) {
            self.saw_emptied(req.pid(), ino.0);
        }
        let mtime = mtime.map(|time| match time {
            TimeOrNow::SpecificTime(time) => time,
            TimeOrNow::Now => SystemTime::now(),
        });
        if let Err(e) = self.set_meta(ino.0, mode, mtime) {
            reply.error(e);
            return;
        }
        drop(writing);
        match self.attr(ino.0) {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(e) => reply.error(e),
        }
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let _timed = self.request_timed("opendir", ino.0, None);
        if let Some(ctx) = self.served_ctx_for(ino.0) {
            let (listings, handle) = (Arc::clone(&self.listings), self.next_handle.fetch_add(1, Ordering::Relaxed));
            self.pool.run(move || match ctx.list(ino.0) {
                Ok(entries) => {
                    listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(handle, std::sync::Arc::new(entries));
                    reply.opened(FileHandle(handle), FopenFlags::empty());
                },
                Err(e) => reply.error(e),
            });
            return;
        }
        // Listed once when opened, so reading it in parts is consistent
        match self.list(ino.0) {
            Ok(entries) => {
                let handle = self.next_handle.fetch_add(1, Ordering::Relaxed);
                self.listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(handle, std::sync::Arc::new(entries));
                reply.opened(FileHandle(handle), FopenFlags::empty());
            },
            Err(e) => reply.error(e),
        }
    }

    fn readdir(&self, _req: &Request, ino: INodeNo, fh: FileHandle, offset: u64, mut reply: ReplyDirectory) {
        let listing = self.listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&fh.0).cloned();
        let Some(entries) = listing else {
            reply.error(Errno::EBADF);
            return;
        };
        let parent = self.inodes().parent(ino.0);
        let dots = [(b".".to_vec(), ino.0, FileType::Directory), (b"..".to_vec(), parent, FileType::Directory)];
        for (i, (name, child, kind)) in dots.iter().chain(entries.iter()).enumerate().skip(usize::try_from(offset).unwrap_or(usize::MAX)) {
            if reply.add(INodeNo(*child), u64::try_from(i).unwrap_or(u64::MAX).saturating_add(1), *kind, OsStr::from_bytes(name)) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _flags: OpenFlags, reply: ReplyEmpty) {
        self.listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&fh.0);
        reply.ok();
    }
}

/// Mount the soup at `dir` until interrupted, or unmounted
/// (`fusermount3 -u`), then unmount it.
pub fn mount(soup: Soup, dir: &Path) -> io::Result<()> {
    let soup = soup.at_dir(dir.canonicalize()?);
    let mut config = fuser::Config::default();
    config.mount_options = vec![MountOption::FSName("holokeep".into()), MountOption::Subtype("hk".into())];
    config.n_threads = Some(THREADS);
    if soup.work.is_none() {
        config.mount_options.push(MountOption::RO);
    }
    // Signals wait for this thread to take them, so the filesystem's
    // threads, which inherit the mask, don't die of them still mounted
    let mut signals = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: sigemptyset initializes the set, and the rest only read it
    let signals = unsafe {
        libc::sigemptyset(signals.as_mut_ptr());
        let mut signals = signals.assume_init();
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&raw mut signals, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &raw const signals, std::ptr::null_mut());
        signals
    };
    let session = fuser::spawn_mount(soup, dir, &config)?;
    let poll = libc::timespec { tv_sec: 0, tv_nsec: 200_000_000 };
    loop {
        if session.guard.is_finished() {
            // Unmounted from outside
            return session.join();
        }
        // SAFETY: both pointers are to initialized values that outlive the call
        if unsafe { libc::sigtimedwait(&raw const signals, std::ptr::null_mut(), &raw const poll) } > 0 {
            return session.umount_and_join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::cid::{AnyCid, CidVersion};
    use crate::import::Importer;
    use crate::testutil::Scratch;

    fn ino(soup: &Soup, path: &str) -> Result<FileAttr, Errno> {
        let mut attr = soup.attr(1)?;
        for name in path.split('/').filter(|name| !name.is_empty()) {
            attr = soup.resolve(attr.ino.0, OsStr::new(name))?;
        }
        Ok(attr)
    }

    fn names(soup: &Soup, path: &str) -> Vec<String> {
        let attr = ino(soup, path).expect("path");
        soup.list(attr.ino.0).expect("list").into_iter().map(|(name, _, _)| String::from_utf8(name).expect("utf-8")).collect()
    }

    fn read(soup: &Soup, path: &str) -> Vec<u8> {
        let attr = ino(soup, path).expect("path");
        soup.read(attr.ino.0, 0, usize::try_from(attr.size).expect("size")).expect("read")
    }

    /// A repo with an anchor served by node `me`'s service `notes`, and a
    /// filesystem in memory serving it on a socket the configuration names,
    /// in a directory only this user may write.
    fn served(scratch: &Scratch, fs: crate::ninep::memfs::MemFs) -> (Soup, Link, crate::ninep::memfs::Shared, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let repo = scratch.path().join("repo");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.serve_anchor(&anchor, b"me", "notes", false).expect("serve");
        drop(catalog);
        let run = scratch.path().join("run");
        std::fs::create_dir_all(&run).expect("mkdir");
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let socket = run.join("notes.9p");
        let shared = crate::ninep::memfs::Shared::new(fs);
        crate::ninep::memfs::listen(shared.clone(), &socket).expect("listen");
        std::fs::write(repo.join(crate::config::FILE), format!("[[serve]]\nname = \"notes\"\nsocket = {:?}\n", socket.display().to_string())).expect("config");
        std::fs::set_permissions(repo.join(crate::config::FILE), std::fs::Permissions::from_mode(0o644)).expect("chmod");
        let opened = repo.clone();
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).serving(repo.clone(), b"me".to_vec()).writable(repo.join("work"));
        (soup, anchor, shared, socket)
    }

    #[test]
    fn machines_that_keep_an_anchor_are_shown_by_name() {
        let scratch = Scratch::new("mount-machines");
        let repo = scratch.path().join("repo");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let [theseus, miny] = [(); 2].map(|()| crate::keys::Key::generate().expect("key").id());
        catalog.name_device(&theseus, "theseus").expect("name");
        catalog.name_device(&miny, "miny").expect("name");
        crate::machine::keep(&mut catalog, &theseus, crate::machine::SHELL).expect("keep");
        drop(catalog);
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&repo)), None);
        assert_eq!(names(&soup, "machines"), ["theseus"], "miny keeps none");
        assert_eq!(ino(&soup, "machines/theseus").expect("there").kind, FileType::Directory);
        assert_eq!(names(&soup, "machines/theseus"), ["shell"]);
        assert!(ino(&soup, "machines/miny").is_err() && ino(&soup, "machines/nobody").is_err());
        let there = ino(&soup, "machines/theseus").expect("there").ino.0;
        assert_eq!(soup.inodes().parent(there), 5, "its .. is machines/");
    }

    #[test]
    fn a_served_anchor_is_its_servers_tree_as_it_is_now() {
        let scratch = Scratch::new("mount-served");
        let mut fs = crate::ninep::memfs::MemFs::new();
        fs.file("notes/today.md", b"hello");
        fs.symlink("latest", "notes/today.md");
        let (soup, anchor, shared, _) = served(&scratch, fs);
        let top = format!("anchors/{anchor}");

        let dir = ino(&soup, &top).expect("served");
        assert_eq!(dir.kind, FileType::Directory);
        assert_eq!(soup.ttl(dir.ino.0), Duration::ZERO, "nothing served is cached");
        assert_eq!(names(&soup, &top), ["latest", "notes"]);
        assert_eq!(soup.link(ino(&soup, &format!("{top}/latest")).expect("link").ino.0).expect("readlink"), b"notes/today.md");

        // Who's asking is said by the mount, not the caller
        let attached = shared.lock().attached.clone();
        assert_eq!(attached.len(), 1, "one root for the anchor");
        let first = attached.first().expect("attached");
        assert_eq!((first.aname.clone(), first.n_uname), (anchor.to_string().into_bytes(), rustix::process::getuid().as_raw()));

        // Reading and writing what's there now, as the server has it
        let file = ino(&soup, &format!("{top}/notes/today.md")).expect("file");
        assert_eq!(file.size, 5);
        let fh = soup.served_open(file.ino.0, libc::O_RDWR).expect("served").expect("open");
        assert_eq!(soup.read_handle(fh, 0, 100).expect("served").expect("read"), b"hello");
        assert_eq!(soup.write(fh, 5, b", world").expect("write"), 7);
        soup.release(fh);
        assert_eq!(shared.lock().read("notes/today.md").as_deref(), Some(b"hello, world".as_slice()));
        shared.lock().file("notes/new-there.md", b"made by the server");
        assert!(names(&soup, &format!("{top}/notes")).contains(&"new-there.md".to_owned()), "listed as it is now");

        // Making, renaming and removing, all the server's
        let notes = ino(&soup, &format!("{top}/notes")).expect("dir").ino.0;
        let (made, fh) = soup.served_create(notes, OsStr::new("made.md"), libc::O_RDWR | libc::O_CREAT, 0o644).expect("served").expect("create");
        assert_eq!(made.kind, FileType::RegularFile);
        soup.write(fh, 0, b"mine").expect("write");
        soup.release(fh);
        soup.served_mkdir(notes, OsStr::new("sub"), 0o755).expect("served").expect("mkdir");
        let sub = ino(&soup, &format!("{top}/notes/sub")).expect("sub").ino.0;
        soup.served_rename(notes, OsStr::new("made.md"), sub, OsStr::new("moved.md")).expect("served").expect("rename");
        assert_eq!(shared.lock().read("notes/sub/moved.md").as_deref(), Some(b"mine".as_slice()));
        assert_eq!(soup.served_unlink(notes, OsStr::new("sub"), true).expect("served"), Err(Errno::ENOTEMPTY));
        soup.served_unlink(sub, OsStr::new("moved.md"), false).expect("served").expect("unlink");
        soup.served_unlink(notes, OsStr::new("sub"), true).expect("served").expect("rmdir");
        let truncated = soup.served_setattr(file.ino.0, served::set_attr(None, Some(2), None, None)).expect("served").expect("setattr");
        assert_eq!(truncated.size, 2);
        assert_eq!(shared.lock().read("notes/today.md").as_deref(), Some(b"he".as_slice()));

        // Nothing renames out of what's served
        let soup_root = 1;
        assert_eq!(soup.served_rename(notes, OsStr::new("today.md"), soup_root, OsStr::new("x")), Some(Err(Errno::EXDEV)));
        assert_eq!(soup.served_rename(soup_root, OsStr::new("x"), soup_root, OsStr::new("y")), None, "nothing served: not for this");
    }

    #[test]
    fn an_anchor_served_elsewhere_or_by_no_service_here_isnt_reached_here() {
        let scratch = Scratch::new("mount-served-not");
        let (soup, anchor, shared, _) = served(&scratch, crate::ninep::memfs::MemFs::new());
        let repo = scratch.path().join("repo");
        // Another node's, reached through this node's, which isn't running
        let other = Catalog::open_repo(&repo).expect("catalog").new_anchor().expect("anchor");
        Catalog::open_repo(&repo).expect("catalog").serve_anchor(&other, b"someone else", "notes", false).expect("serve");
        let there = ino(&soup, &format!("anchors/{other}")).expect("a directory, without asking").ino.0;
        let (_, route, _, _) = soup.served_at(there).expect("served elsewhere");
        assert!(route.starts_with('@') && route.ends_with("/notes"), "{route}");
        assert_eq!(soup.list(there).map(|_| ()), Err(Errno::ENOTCONN));
        // A service this node hasn't got
        Catalog::open_repo(&repo).expect("catalog").serve_anchor(&anchor, b"me", "absent", false).expect("serve");
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("a directory, without asking").ino.0;
        assert_eq!(soup.list(top).map(|_| ()), Err(Errno::ECONNREFUSED));
        assert_eq!(soup.attr(top).map(|_| ()), Err(Errno::ECONNREFUSED));
        assert!(shared.lock().attached.is_empty(), "nothing connected to for either");
    }

    #[test]
    fn a_server_gone_is_not_connected_till_its_back() {
        let scratch = Scratch::new("mount-served-gone");
        let (soup, anchor, shared, socket) = served(&scratch, crate::ninep::memfs::MemFs::new());
        let top = format!("anchors/{anchor}");
        let dir = ino(&soup, &top).expect("served").ino.0;
        // Stopped: hung up, and its socket gone
        shared.hang_up();
        std::fs::remove_file(&socket).expect("remove");
        assert_eq!(soup.attr(dir).map(|_| ()), Err(Errno::ENOTCONN));
        assert_eq!(soup.list(dir).map(|_| ()), Err(Errno::ENOTCONN));
        // Back
        crate::ninep::memfs::listen(shared, &socket).expect("listen again");
        assert!(soup.attr(dir).is_ok(), "connected again");
    }

    #[test]
    fn the_soup_by_cid_anchor_and_tag() {
        let scratch = Scratch::new("mount");
        let t = scratch.path().join("t");
        std::fs::create_dir_all(t.join("sub")).expect("mkdir");
        std::fs::write(t.join("hello"), "hello world").expect("write");
        std::fs::write(t.join("sub/big"), vec![7u8; 300_000]).expect("write");
        std::os::unix::fs::symlink("hello", t.join("link")).expect("symlink");
        let repo = scratch.path().join("repo");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let root = AnyCid::V1(Importer::default().add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &root).expect("set");
        let hello: Block = Block::hash(crate::cid::Cidv1Spec::default(), b"hello world".as_slice().into());
        let hello = catalog.cid_of(hello.cid().multihash()).expect("cid").expect("cid");
        catalog.tag(&hello, &crate::claim::tag("greeting").expect("tag")).expect("tag");
        catalog.tag(&hello, &crate::claim::tag("mime:text/plain").expect("tag")).expect("tag");
        // Its big file's whole CID, which is no block, said to be the same
        let big: Link = Importer { chunk_size: 100_000, ..Importer::default() }.add_file(vec![7u8; 300_000].as_slice(), &mut catalog).expect("add").cid.into();
        let whole: Link = AnyCid::V1(Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), vec![7u8; 300_000].into()).cid().clone());
        catalog.say_same(&[big, whole.clone()], Some(crate::same::UNIXFS)).expect("the same");
        drop(catalog);
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&repo)), None);
        assert_eq!(read(&soup, &format!("cid/{whole}")), vec![7u8; 300_000], "read through its layout");
        assert_eq!(ino(&soup, &format!("cid/{whole}")).expect("whole").size, 300_000);

        assert_eq!(names(&soup, ""), ["cid", "anchors", "tags", "machines"]);
        assert!(names(&soup, "cid").is_empty());
        let by_cid = format!("cid/{root}");
        assert_eq!(names(&soup, &by_cid), ["hello", "link", "sub"]);
        assert_eq!(read(&soup, &format!("{by_cid}/hello")), b"hello world");
        assert_eq!(read(&soup, &format!("{by_cid}/sub/big")), vec![7u8; 300_000]);
        let big = ino(&soup, &format!("{by_cid}/sub/big")).expect("big");
        assert_eq!(big.kind, FileType::RegularFile);
        assert_eq!(soup.read(big.ino.0, 299_990, 100).expect("read").len(), 10);
        let link = ino(&soup, &format!("{by_cid}/link")).expect("link");
        assert_eq!((link.kind, soup.link(link.ino.0).expect("readlink")), (FileType::Symlink, b"hello".to_vec()));
        // A CID's one inode wherever it's reached, but an anchor's paths are
        // its own, being writable
        assert_eq!(ino(&soup, &format!("tags/greeting/{hello}")).expect("tagged").ino, ino(&soup, &format!("{by_cid}/hello")).expect("cid").ino);
        assert_ne!(ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino, ino(&soup, &by_cid).expect("cid").ino);
        assert_eq!(names(&soup, "anchors"), [anchor.to_string()]);
        assert_eq!(names(&soup, &format!("anchors/{anchor}/sub")), ["big"]);
        assert_eq!(names(&soup, "tags"), ["greeting", "mime:text%2Fplain"]);
        // Named as the directories naming it do, and found by CID too
        assert_eq!(names(&soup, "tags/greeting"), ["hello"]);
        assert_eq!(read(&soup, "tags/greeting/hello"), b"hello world");
        assert_eq!(ino(&soup, "tags/greeting/hello").expect("named").ino, ino(&soup, &format!("tags/greeting/{hello}")).expect("by CID").ino);
        // Unlisted, by its mark whatever the rest
        let mark = multibase::Base::Base32Lower.encode(hello.digest_ref()).get(..8).expect("mark").to_owned();
        assert_eq!(read(&soup, &format!("tags/greeting/hi~{mark}.txt")), b"hello world");
        assert_eq!(ino(&soup, "tags/greeting/hi~aaaaaaaa.txt").err(), Some(Errno::ENOENT));
        // A query's looked up, not listed: there, matching or not
        assert_eq!(names(&soup, "tags/greeting,-nothing"), ["hello"]);
        assert!(names(&soup, "tags/greeting,nothing").is_empty());
        assert_eq!(names(&soup, "tags"), ["greeting", "mime:text%2Fplain"]);
        assert_eq!(ino(&soup, "tags/-greeting").err(), Some(Errno::ENOENT), "a term's first factor isn't negated");
        // A tag with what no file's name can have, as a URL writes it
        assert_eq!(names(&soup, "tags/mime:text%2Fplain"), ["hello"]);
        assert_eq!(names(&soup, "tags/mime:text%2fplain"), ["hello"], "in either case");
        assert_eq!(names(&soup, "tags/greeting,mime:text%2Fplain"), ["hello"]);
        assert_eq!(ino(&soup, "tags/mime:text%2").err(), Some(Errno::ENOENT), "cut short");

        // The empty identity CID is an empty file, but nothing else not here is anything
        assert_eq!(ino(&soup, "cid/bafkqaaa").expect("identity").size, 0);
        let absent: Block = Block::hash(crate::cid::Cidv1Spec::default(), b"absent".as_slice().into());
        let absent = format!("cid/{}", AnyCid::V1(absent.cid().clone()));
        for missing in ["nope", "cid/nope", &absent, &format!("{by_cid}/nope"), "tags/nope", &format!("anchors/{root}")] {
            assert_eq!(ino(&soup, missing).err(), Some(Errno::ENOENT), "{missing}");
        }
        assert_eq!(soup.read(ino(&soup, &by_cid).expect("dir").ino.0, 0, 1).err(), Some(Errno::EISDIR));
    }

    #[test]
    fn listing_fetches_no_files() {
        use crate::store::BlockIndex as _;
        let scratch = Scratch::new("mount-list");
        let t = scratch.path().join("t");
        std::fs::create_dir_all(t.join("sub")).expect("mkdir");
        for i in 0..5 {
            std::fs::write(t.join(format!("f{i}")), vec![b'x'; 1000 * (i + 1)]).expect("write");
        }
        std::fs::write(t.join("sub/g"), "under").expect("write");
        let mut there = Catalog::open_repo(&scratch.path().join("there")).expect("catalog");
        let root = AnyCid::V1(Importer::default().add_path(&t, &mut there, &mut |_, _| {}).expect("import").expect("root").cid);
        // Here: the structure, none of the files
        let here = scratch.path().join("here");
        let catalog = Catalog::open_repo(&here).expect("catalog");
        for key in there.keys().expect("keys") {
            let cid = there.cid_of(key.as_ref()).expect("cid").expect("cid");
            if cid.codec() != crate::cid::RAW_CODEC {
                catalog.put_block(&there.get_block(&cid).expect("get").expect("block"), CidVersion::V1).expect("put");
            }
        }
        drop(catalog);
        let asked = std::sync::Arc::new(Mutex::new(Vec::<Link>::new()));
        let noted = std::sync::Arc::clone(&asked);
        let fetcher: Fetcher = Box::new(move |cids: &[Link]| {
            noted.lock().expect("lock").extend_from_slice(cids);
            false
        });
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&here)), Some(fetcher));
        let dir = ino(&soup, &format!("cid/{root}")).expect("dir");
        let entries = soup.list(dir.ino.0).expect("list");
        assert_eq!(entries.len(), 6);
        for i in 0..5 {
            let attr = ino(&soup, &format!("cid/{root}/f{i}")).expect("file");
            assert_eq!((attr.kind, attr.size), (FileType::RegularFile, 1000 * (i + 1)));
        }
        assert_eq!(names(&soup, &format!("cid/{root}/sub")), ["g"]);
        assert!(asked.lock().expect("lock").is_empty(), "nothing fetched to list: {:?}", asked.lock().expect("lock"));
        // Reading is what fetches
        let f0 = ino(&soup, &format!("cid/{root}/f0")).expect("file");
        assert_eq!(soup.read(f0.ino.0, 0, 10).err(), Some(Errno::ENOENT));
        assert_eq!(asked.lock().expect("lock").len(), 1);
    }

    /// A soup over an anchor of a small tree, writable, and the anchor.
    /// Give the root the rules a new soup starts with.
    fn first_rules(scratch: &Scratch, repo: &Path) {
        let mut catalog = Catalog::open_repo(repo).expect("catalog");
        crate::store::tests::root_with_chunkers(&mut catalog, &scratch.path().join("top"), crate::rules::FIRST);
    }

    fn writable(scratch: &Scratch) -> (Soup, Link, PathBuf) {
        let t = scratch.path().join("t");
        std::fs::create_dir_all(t.join("dir/deep")).expect("mkdir");
        std::fs::write(t.join("a"), "first").expect("write");
        std::fs::write(t.join("big"), vec![3u8; 3_000_000]).expect("write");
        std::fs::write(t.join("dir/b"), "bee").expect("write");
        std::fs::write(t.join("dir/deep/c"), "sea").expect("write");
        let repo = scratch.path().join("repo");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let importer = Importer { hidden: true, ..Importer::default() };
        let root = AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &root).expect("set");
        drop(catalog);
        let opened = repo.clone();
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        (soup, anchor, repo)
    }

    /// A directory was last changed when something in it was made, removed
    /// or renamed, or it was touched: not when it was mounted, nor when a
    /// file in it was written to or only opened to be. It's so in the work
    /// directory, and in what's committed, so on every machine.
    #[test]
    fn a_directorys_mtime_is_when_its_entries_last_changed() {
        let scratch = Scratch::new("mount-dir-times");
        let (soup, anchor, repo) = writable(&scratch);
        soup.committer.set_folds(false);
        let top = format!("anchors/{anchor}");
        let path = |rel: &str| if rel.is_empty() { top.clone() } else { format!("{top}/{rel}") };
        let id = |rel: &str| ino(&soup, &path(rel)).expect("path").ino.0;
        let time = |rel: &str| ino(&soup, &path(rel)).expect("path").mtime;
        // As anything that has no work directory sees it
        let opened = repo.clone();
        let elsewhere = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None);
        let there = |rel: &str| ino(&elsewhere, &path(rel)).expect("path").mtime;
        let commit = || soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        let value = || Catalog::open_repo(&repo).expect("catalog").anchor_value(&anchor).expect("value");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        // Each given an old time, then changed, is seen to have moved or not
        let touch = || ["", "dir", "dir/deep"].map(|rel| soup.set_meta(id(rel), None, Some(old)).expect("touch"));
        let moved = || ["", "dir", "dir/deep"].map(|rel| time(rel) != old);
        let is_old = || { touch(); assert_eq!(moved(), [false; 3]); };

        let none = SystemTime::UNIX_EPOCH;
        assert_eq!(time("dir"), none, "none said, so no one knows");
        // Opened to write, copied out with the directories over it, and written
        let fh = soup.open(id("dir/deep/c"), true, false).expect("open");
        assert_eq!(["", "dir", "dir/deep"].map(time), [none; 3], "only opened");
        soup.write(fh, 0, b"SEA").expect("write");
        soup.release(fh);
        assert_eq!(["", "dir", "dir/deep"].map(time), [none; 3], "only written to");

        is_old();
        let (_, fh) = soup.create(id("dir"), OsStr::new("new")).expect("create");
        soup.release(fh);
        assert_eq!(moved(), [false, true, false], "made in it");
        let made = time("dir");
        commit();
        assert_eq!((time("dir"), there("dir")), (made, made), "committed as it was shown");

        // What comes and goes isn't worth a version
        let was = value();
        let (_, fh) = soup.create(id("dir"), OsStr::new("temp")).expect("create");
        soup.release(fh);
        soup.unlink(id("dir"), OsStr::new("temp")).expect("unlink");
        commit();
        assert_eq!(value(), was);
        assert_eq!(there("dir"), made);
        assert!(time("dir") > made);

        // What only marks say: nothing of it's in the work directory
        is_old();
        soup.unlink(id("dir"), OsStr::new("b")).expect("unlink");
        assert_eq!(moved(), [false, true, false], "removed from it");
        is_old();
        soup.rename(id(""), OsStr::new("a"), id("dir/deep"), OsStr::new("a"), false).expect("rename");
        assert_eq!(moved(), [true, false, true], "out of one and into another");
        is_old();
        soup.rename(id("dir"), OsStr::new("deep"), id(""), OsStr::new("deep"), false).expect("rename");
        assert_eq!((time("deep"), time("dir") != old, time("") != old), (old, true, true), "what's moved is as it was");
        soup.mkdir(id("deep"), OsStr::new("made")).expect("mkdir");
        assert!(time("deep") != old && time("deep/made") > old);
        commit();
        for rel in ["", "dir", "deep", "deep/made"] {
            assert_eq!(there(rel), time(rel), "{rel:?}");
        }

        // Set back once it's all there, as copying a tree with its times does
        soup.set_meta(id("deep"), None, Some(old)).expect("touch");
        commit();
        assert_eq!(there("deep"), old);
        soup.rmdir(id("deep"), OsStr::new("made")).expect("rmdir");
        assert_ne!(time("deep"), old);
    }

    /// Whatever comes to be under a name is tagged by it, and by what's in
    /// it, as files unpacked are; another name adds its own, and other
    /// contents are another type, which what they replaced no longer lists.
    #[test]
    fn what_s_written_is_tagged_by_its_name_and_contents() {
        let scratch = Scratch::new("mount-sniffed");
        let (soup, anchor, repo) = writable(&scratch);
        let top = format!("anchors/{anchor}");
        // As the node does, soon after
        let read_all = || crate::tags::reading::read_all(&mut Catalog::open_repo(&repo).expect("catalog")).expect("read");
        let tags = |rel: &str| {
            let said = soup.xattr(ino(&soup, &format!("{top}/{rel}")).expect("path").ino.0, OsStr::new("user.xdg.tags")).unwrap_or_default();
            let mut tags: Vec<String> = String::from_utf8(said).expect("utf-8").split(',').filter(|tag| !tag.is_empty()).map(str::to_owned).collect();
            tags.sort();
            tags
        };
        let dir = ino(&soup, &top).expect("top").ino.0;
        // As `unzip` does: directories, and files in them
        let deep = soup.mkdir(soup.mkdir(dir, OsStr::new("out")).expect("mkdir").ino.0, OsStr::new("deep")).expect("mkdir").ino.0;
        for (name, data) in [("a.TXT", b"some words\n".as_slice()), ("none", b"\0\x01\x02\x03"), ("empty.txt", b"")] {
            let (_, fh) = soup.create(deep, OsStr::new(name)).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        }
        soup.commit();
        assert_eq!(tags("out/deep/a.TXT"), ["ext:.txt"], "at once");
        read_all();
        assert_eq!(tags("out/deep/a.TXT"), ["ext:.txt", "mime:text/*", "mime:text/plain"]);
        assert!(tags("out/deep/none").is_empty() && tags("out/deep/empty.txt").is_empty());
        assert!(tags("a").is_empty(), "what was there already isn't looked at");

        soup.rename(deep, OsStr::new("a.TXT"), dir, OsStr::new("a.md"), false).expect("rename");
        soup.commit();
        assert_eq!(tags("a.md"), ["ext:.md", "ext:.txt", "mime:text/*", "mime:text/plain"]);

        save(&soup, &anchor, "a.md", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0");
        read_all();
        assert_eq!(tags("a.md"), ["ext:.md", "ext:.txt", "mime:image/*", "mime:image/png"]);
        assert!(ino(&soup, "tags/mime:text%2Fplain").is_err(), "nothing's listed as what it was");
    }

    /// What says no mtime itself is shown with the one its import said: in
    /// an anchor, by CID, and once it's copied out to be written to.
    #[test]
    fn what_s_imported_is_shown_with_its_mtime() {
        let scratch = Scratch::new("mount-import-times");
        let (soup, anchor, repo) = writable(&scratch);
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let path = |rel: &str| format!("anchors/{anchor}/{rel}");
        let at = |rel: &str| crate::fs::find(&catalog, Path::new(&path(rel))).expect("found").at.expect("there");
        let time = |path: &str| ino(&soup, path).expect("path").mtime.duration_since(SystemTime::UNIX_EPOCH).expect("after").as_secs();
        let said = [("a", 1_000), ("big", 2_000), ("dir", 3_000)].map(|(rel, secs)| (rel, at(rel), secs));
        assert_eq!(time(&path("a")), 0, "no one knows");
        for (_, cid, secs) in &said {
            catalog.say_mtime(cid, i64::try_from(*secs).expect("secs")).expect("say");
        }
        for (rel, cid, secs) in &said {
            assert_eq!((time(&path(rel)), time(&format!("cid/{cid}"))), (*secs, *secs), "{rel}");
        }
        soup.set_meta(ino(&soup, &path("a")).expect("a").ino.0, Some(0o600), None).expect("chmod");
        soup.commit();
        assert_eq!((time(&path("a")), time(&path("dir"))), (1_000, 3_000), "chmod isn't a change of what's in it");
    }

    /// A directory made at the top, an anchor of its own, says when it was
    /// made, and the top when it was made in it; and one moved there from
    /// another anchor is as it was.
    #[test]
    fn a_directory_moved_to_another_anchor_keeps_its_mtime() {
        let scratch = Scratch::new("mount-dir-times-between");
        let (soup, anchor, _) = writable(&scratch);
        let (began, old) = (SystemTime::now(), SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        assert_eq!(soup.attr(ROOT).expect("root").mtime, SystemTime::UNIX_EPOCH);
        let other = soup.mkdir(ROOT, OsStr::new("other")).expect("mkdir");
        assert!(other.mtime + Duration::from_secs(1) > began && soup.attr(ROOT).expect("root").mtime > old);
        let id = |path: &str| ino(&soup, path).expect("path").ino.0;
        let top = id(&format!("anchors/{anchor}"));
        for dir in ["dir", "dir/deep"] {
            soup.set_meta(id(&format!("anchors/{anchor}/{dir}")), None, Some(old)).expect("touch");
        }
        soup.rename(top, OsStr::new("dir"), other.ino.0, OsStr::new("dir"), false).expect("rename");
        assert_eq!(["other/dir", "other/dir/deep"].map(|path| ino(&soup, path).expect("moved").mtime), [old; 2]);
        assert!(soup.attr(top).expect("from").mtime > old, "it went from here");
    }

    #[test]
    fn dot_dot_is_the_directory_each_is_in() {
        let scratch = Scratch::new("mount-dotdot");
        let (soup, anchor, repo) = writable(&scratch);
        // Another anchor, mounting the first as `m`
        let outer_tree = scratch.path().join("outer");
        std::fs::create_dir_all(&outer_tree).expect("mkdir");
        std::os::unix::fs::symlink(format!("/anchors/{anchor}"), outer_tree.join("m")).expect("symlink");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let importer = Importer { hidden: true, ..Importer::default() };
        let value = AnyCid::V1(importer.add_path(&outer_tree, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let outer = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&outer, &value).expect("set");
        drop(catalog);
        let parent = |path: &str| {
            let at = ino(&soup, path).expect("path").ino.0;
            soup.inodes().parent(at)
        };
        let at = |path: &str| ino(&soup, path).expect("path").ino.0;

        let top = format!("anchors/{anchor}");
        assert_eq!(parent(&format!("{top}/dir/deep")), at(&format!("{top}/dir")));
        assert_eq!(parent(&format!("{top}/dir")), at(&top));
        assert_eq!(parent(&top), at("anchors"));
        assert_eq!(parent("anchors"), ROOT);
        let top_parent = soup.inodes().parent(ROOT);
        assert_eq!(top_parent, ROOT);
        // Through a mount point, what's in it is in it, and it's in its directory
        let mounted = format!("anchors/{outer}/m");
        assert_eq!(parent(&format!("{mounted}/dir/deep")), at(&format!("{mounted}/dir")));
        assert_eq!(parent(&format!("{mounted}/dir")), at(&mounted));
        assert_eq!(parent(&mounted), at(&format!("anchors/{outer}")));
        assert_ne!(at(&format!("{mounted}/dir")), at(&format!("{top}/dir")), "one directory for each place it's reached");
    }

    /// What the anchor is now, imported from scratch for comparing.
    fn expect_tree(scratch: &Scratch, files: &[(&str, &[u8])]) -> Link {
        let t = scratch.path().join("expected");
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).expect("mkdir");
        for (path, data) in files {
            let path = t.join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, data).expect("write");
        }
        let mut catalog = Catalog::standard(crate::store::Db::memory().expect("db")).expect("catalog");
        let importer = Importer { hidden: true, ..Importer::default() };
        AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid)
    }

    fn value(repo: &Path, anchor: &Link) -> Link {
        Catalog::open_repo(repo).expect("catalog").anchor_value(anchor).expect("value").expect("set")
    }

    /// What an anchor's value holds, as `expect_tree` or `expect_file`
    /// would import it: written out, and imported again without its files'
    /// modes and mtimes.
    fn content(repo: &Path, anchor: &Link) -> Link {
        let scratch = Scratch::new("content");
        let out = scratch.path().join("out");
        export::get(&Catalog::open_repo(repo).expect("catalog"), &value(repo, anchor), &out).expect("get");
        let mut catalog = Catalog::standard(crate::store::Db::memory().expect("db")).expect("catalog");
        let importer = Importer { hidden: true, ..Importer::default() };
        AnyCid::V1(importer.add_path(&out, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid)
    }

    /// Commits that commands ask for, as `hk note` does, don't make an
    /// anchor one that's written to often.
    #[test]
    fn commits_asked_for_leave_the_pace_alone() {
        let scratch = Scratch::new("mount-asked");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let write = |name: &str| {
            let (_, fh) = soup.create(dir, OsStr::new(name)).expect("create");
            soup.write(fh, 0, b"words").expect("write");
            soup.release(fh);
        };
        for name in ["one", "two", "three", "four"] {
            let was = value(&repo, &anchor);
            write(name);
            soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
            assert_ne!(value(&repo, &anchor), was, "{name}: committed when asked");
        }
        let was = value(&repo, &anchor);
        write("five");
        soup.committer.commit_as_of(&mut Catalog::open_repo(&repo).expect("catalog"), false, std::time::Instant::now() + Duration::from_secs(2));
        assert_ne!(value(&repo, &anchor), was, "once it's quiet, as any other");
    }

    #[test]
    fn a_file_left_open_is_committed_as_it_was_synced() {
        let scratch = Scratch::new("mount-fsync");
        let (soup, anchor, repo) = writable(&scratch);
        let was = value(&repo, &anchor);
        let later = |secs| std::time::Instant::now() + Duration::from_secs(secs);
        let commit = |secs| soup.committer.commit_as_of(&mut Catalog::open_repo(&repo).expect("catalog"), false, later(secs));
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("db")).expect("create");
        soup.write(fh, 0, b"one").expect("write");
        commit(3600);
        assert_eq!(value(&repo, &anchor), was, "open, and never said to be whole");

        // Synced, as a database does each transaction
        soup.fsync(fh, true).expect("fsync");
        commit(2);
        let one = value(&repo, &anchor);
        assert_ne!(one, was);
        assert_eq!(read(&soup, &format!("cid/{one}/db")), b"one");

        // Written to since: not whole till it's synced again
        soup.write(fh, 3, b" two").expect("write");
        commit(3600);
        assert_eq!(value(&repo, &anchor), one);
        soup.fsync(fh, false).expect("fsync");
        commit(3600);
        let two = value(&repo, &anchor);
        assert_eq!(read(&soup, &format!("cid/{two}/db")), b"one two");

        // What's whole is whatever's open to write but unwritten, and
        // whatever's renamed or removed, as a database's journal is
        let (_, journal) = soup.create(dir, OsStr::new("db-journal")).expect("create");
        soup.write(journal, 0, b"undo").expect("write");
        soup.fsync(journal, true).expect("fsync");
        let (_, idle) = soup.create(dir, OsStr::new("idle")).expect("create");
        soup.release(journal);
        soup.unlink(dir, OsStr::new("db-journal")).expect("unlink");
        commit(3600);
        let two = value(&repo, &anchor);
        assert_eq!(names(&soup, &format!("cid/{two}")), ["a", "big", "db", "dir", "idle"]);
        soup.release(idle);

        // Not set if it's written to as it's imported
        soup.write(fh, 7, b" three").expect("write");
        let mount = Catalog::open_repo(&repo).expect("catalog").mounts().expect("mounts").into_iter().find(|mount| mount.anchor == anchor).expect("mount");
        assert_eq!(Catalog::open_repo(&repo).expect("catalog").remount_if(&mount, &|| false).expect("remount"), None);
        assert_eq!(value(&repo, &anchor), two, "as it was");
        soup.release(fh);
        soup.commit();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/db")), b"one two three");
        assert_ne!(value(&repo, &anchor), two);
    }

    /// A write waiting for the database holds up nothing that only reads:
    /// not open files, not paths, not even the file it's writing to.
    #[test]
    fn reads_go_on_while_a_write_waits() {
        let scratch = Scratch::new("mount-reads-beside");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        for (name, data) in [("waits", b"before".as_slice()), ("other", b"other".as_slice())] {
            let (_, fh) = soup.create(dir, OsStr::new(name)).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        }
        // Open to write as it's committed, so it stays in the work
        // directory, and what it was committed as is kept before it's
        // written to, which waits on the database
        let waits = ino(&soup, &format!("anchors/{anchor}/waits")).expect("waits").ino.0;
        let writing = soup.open(waits, true, false).expect("open");
        soup.commit();
        let other = ino(&soup, &format!("anchors/{anchor}/other")).expect("other").ino.0;
        let reading = soup.open(other, false, false).expect("open");
        let soup = std::sync::Arc::new(soup);

        let lock = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
        lock.execute_batch("BEGIN IMMEDIATE").expect("lock");
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (soup, finished) = (std::sync::Arc::clone(&soup), std::sync::Arc::clone(&finished));
            std::thread::spawn(move || {
                // On its own thread, as each of the filesystem's has its own
                let written = soup.write(writing, 0, b"AFTER!");
                finished.store(true, Ordering::SeqCst);
                written
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!finished.load(Ordering::SeqCst), "it's meant to be waiting");
        let quick = std::time::Instant::now();
        assert_eq!(soup.read_handle(reading, 0, 100).expect("handle").expect("read"), b"other");
        assert_eq!(soup.read(other, 0, 100).expect("read"), b"other");
        assert_eq!(soup.read(waits, 0, 100).expect("read"), b"before", "what's being written, as it was");
        assert!(names(&soup, &format!("anchors/{anchor}")).contains(&"waits".to_owned()));
        assert!(quick.elapsed() < std::time::Duration::from_secs(2), "{:?}", quick.elapsed());
        assert!(!finished.load(Ordering::SeqCst), "it's still meant to be waiting");

        lock.execute_batch("COMMIT").expect("unlock");
        assert_eq!(writer.join().expect("writer"), Ok(6));
        assert_eq!(soup.read(waits, 0, 100).expect("read"), b"AFTER!");
        soup.release(writing);
        soup.release(reading);
    }

    /// A file opened to write is made as big as it is, full of holes, to be
    /// filled as it's used. Noting that means waiting for the database, so
    /// held up there, it's read as what the anchor had, not as holes.
    #[test]
    fn a_file_being_opened_to_write_is_not_read_as_holes() {
        let scratch = Scratch::new("mount-holes");
        let (soup, anchor, repo) = writable(&scratch);
        let big = ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        // The first opened to write makes the anchor's overlay, which waits
        // too: it's noting the file that's to be waited for
        let first = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        soup.release(soup.open(first, true, false).expect("open"));
        let soup = std::sync::Arc::new(soup);
        let lock = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
        lock.execute_batch("BEGIN IMMEDIATE").expect("lock");
        let opening = {
            let soup = std::sync::Arc::clone(&soup);
            std::thread::spawn(move || soup.open(big, true, false))
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!opening.is_finished(), "it's meant to be waiting");
        assert_eq!(soup.read(big, 2_000_000, 4), Ok(vec![3; 4]));

        lock.execute_batch("COMMIT").expect("unlock");
        let fh = opening.join().expect("opening").expect("open");
        assert_eq!(soup.read_handle(fh, 2_000_000, 4).expect("handle"), Ok(vec![3; 4]));
        assert_eq!(soup.read(big, 2_000_000, 4), Ok(vec![3; 4]));
        soup.release(fh);
    }

    /// A file known to be partial that was never made, as when a mount ended
    /// between the two, is forgotten; one that was made is filled still.
    #[test]
    fn a_partial_file_never_made_is_forgotten() {
        let scratch = Scratch::new("mount-partial-gone");
        let (soup, anchor, repo) = writable(&scratch);
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let work = repo.join("work");
        let base = catalog.anchor_value(&anchor).expect("value").expect("set");
        for name in ["made", "never"] {
            catalog.set_partial(&overlay::Partial::new(anchor.clone(), PathBuf::from(name), base.clone(), 10)).expect("partial");
        }
        let made = work_path(&work, &anchor, Path::new("made"));
        std::fs::create_dir_all(made.parent().expect("parent")).expect("mkdir");
        std::fs::write(&made, b"").expect("made");
        let filler = write::Filler::new(Some(work));
        filler.load(&catalog);
        let left: Vec<PathBuf> = catalog.partials().expect("partials").into_iter().map(|partial| partial.path).collect();
        assert_eq!(left, [PathBuf::from("made")]);
        drop(soup);
    }

    /// A commit doesn't go ahead with a change underway, which might replace
    /// what it's committing with no copy kept. It's not lost, only later.
    #[test]
    fn a_commit_gives_way_to_a_change_underway() {
        let scratch = Scratch::new("mount-commit-gives-way");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("new")).expect("create");
        soup.write(fh, 0, b"written").expect("write");
        soup.release(fh);
        let before = value(&repo, &anchor);
        let later = |secs| std::time::Instant::now().checked_add(std::time::Duration::from_secs(secs)).expect("later");
        let commit = |secs| soup.committer.commit_as_of(&mut Catalog::open_repo(&repo).expect("catalog"), false, later(secs));

        let underway = soup.writing();
        commit(10);
        assert_eq!(value(&repo, &anchor), before, "it gave way");
        drop(underway);
        commit(20);
        assert_ne!(value(&repo, &anchor), before, "and went ahead after, though nothing else was written");
        let read = ino(&soup, &format!("anchors/{anchor}/new")).expect("new").ino.0;
        assert_eq!(soup.read(read, 0, 100).expect("read"), b"written");
    }

    #[test]
    fn a_partial_file_renamed_while_open_reads_whats_there() {
        let scratch = Scratch::new("mount-moved-read");
        let (soup, anchor, _repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let file = ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        let fh = soup.open(file, true, false).expect("open");
        soup.rename(dir, OsStr::new("big"), dir, OsStr::new("moved"), false).expect("rename");
        assert_eq!(soup.read_handle(fh, 1_500_000, 4).expect("handle").expect("read"), [3u8; 4]);
    }

    #[test]
    fn a_write_to_a_partial_file_renamed_while_open_is_kept() {
        let scratch = Scratch::new("mount-moved-write");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let file = ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        let fh = soup.open(file, true, false).expect("open");
        soup.rename(dir, OsStr::new("big"), dir, OsStr::new("moved"), false).expect("rename");
        soup.write(fh, 10, b"KEPT").expect("write");
        soup.release(fh);
        soup.commit();
        let out = scratch.path().join("out");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        crate::export::get(&catalog, &value(&repo, &anchor), &out).expect("export");
        let data = std::fs::read(out.join("moved")).expect("moved");
        assert_eq!(&data[10..14], b"KEPT");
    }

    #[test]
    fn a_file_renamed_while_open_keeps_its_history() {
        let scratch = Scratch::new("mount-moved-history");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("log")).expect("create");
        soup.write(fh, 0, b"one\n").expect("write");
        soup.fsync(fh, false).expect("sync");
        soup.commit();
        soup.rename(dir, OsStr::new("log"), dir, OsStr::new("log.1"), false).expect("rename");
        soup.commit();
        soup.write(fh, 4, b"two\n").expect("write");
        soup.fsync(fh, false).expect("sync");
        soup.commit();
        soup.write(fh, 8, b"three\n").expect("write");
        soup.fsync(fh, false).expect("sync");
        soup.commit();
        soup.release(fh);
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let history = catalog.anchor_history(&anchor).expect("history");
        assert!(history.len() >= 3, "only {} versions", history.len());
        for (n, (_, value)) in history.iter().enumerate() {
            let out = scratch.path().join(format!("out-{n}"));
            crate::export::get(&catalog, value, &out).unwrap_or_else(|e| panic!("version {n} of {} isn't whole: {e}", history.len()));
        }
    }

    /// A partial file open when it's replaced, or removed, is still what it
    /// was to whoever has it open, all of it, though it's at no path now.
    #[test]
    fn a_partial_file_replaced_or_removed_while_open_reads_what_it_was() {
        let scratch = Scratch::new("mount-orphan");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let big = |soup: &Soup| ino(soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        let writing = soup.open(big(&soup), true, false).expect("open");
        let reading = soup.open(big(&soup), false, false).expect("open");

        let (_, fh) = soup.create(dir, OsStr::new(".big.tmp")).expect("create");
        soup.write(fh, 0, b"new").expect("write");
        soup.release(fh);
        soup.rename(dir, OsStr::new(".big.tmp"), dir, OsStr::new("big"), false).expect("rename");
        assert!(unfilled(&repo).is_empty(), "it's nothing to fill now");

        assert_eq!(soup.read_handle(reading, 1_500_000, 4).expect("handle").expect("read"), [3u8; 4]);
        // Written beside what's still to be copied, which doesn't then undo it
        soup.write(writing, 2_500_000, b"mine").expect("write");
        assert_eq!(soup.read_handle(reading, 2_500_000, 6).expect("handle").expect("read"), [b'm', b'i', b'n', b'e', 3, 3]);
        soup.release(writing);
        soup.release(reading);
        let now = big(&soup);
        assert_eq!(soup.read(now, 0, 100).expect("read"), b"new", "and what's there is what replaced it");

        // Removed, likewise; writing to it asks nothing of the anchor
        let reading = soup.open(ino(&soup, &format!("anchors/{anchor}/dir/b")).expect("b").ino.0, true, false).expect("open");
        soup.unlink(ino(&soup, &format!("anchors/{anchor}/dir")).expect("dir").ino.0, OsStr::new("b")).expect("unlink");
        assert_eq!(soup.read_handle(reading, 0, 100).expect("handle").expect("read"), b"bee");
        soup.write(reading, 0, b"BEE").expect("write");
        soup.commit();
        let (out, catalog) = (scratch.path().join("out"), Catalog::open_repo(&repo).expect("catalog"));
        crate::export::get(&catalog, &value(&repo, &anchor), &out).expect("export");
        assert!(!out.join("dir/b").exists(), "committed without it, though it's open and unsynced");
        soup.release(reading);
    }

    /// Whatever's under a directory moved follows it too.
    #[test]
    fn a_partial_file_follows_the_directory_it_is_in() {
        let scratch = Scratch::new("mount-moved-dir");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let sub = soup.mkdir_by(dir, OsStr::new("sub"), None).expect("mkdir").ino.0;
        soup.rename(dir, OsStr::new("big"), sub, OsStr::new("big"), false).expect("into it");
        let fh = soup.open(ino(&soup, &format!("anchors/{anchor}/sub/big")).expect("big").ino.0, true, false).expect("open");
        soup.rename(dir, OsStr::new("sub"), dir, OsStr::new("moved"), false).expect("rename");
        assert_eq!(soup.read_handle(fh, 1_500_000, 4).expect("handle").expect("read"), [3u8; 4]);
        soup.write(fh, 2_500_000, b"KEPT").expect("write");
        soup.release(fh);
        soup.commit();
        let (out, catalog) = (scratch.path().join("out"), Catalog::open_repo(&repo).expect("catalog"));
        crate::export::get(&catalog, &value(&repo, &anchor), &out).expect("export");
        let data = std::fs::read(out.join("moved/big")).expect("big");
        assert_eq!((&data[2_500_000..2_500_004], data[0]), (&b"KEPT"[..], 3));
    }

    /// Another device's set of an anchor, in place of what it is now, making
    /// these changes to it: (name, contents, or none to remove).
    fn set_elsewhere(scratch: &Scratch, repo: &Path, anchor: &Link, changes: &[(&str, Option<&[u8]>)]) -> Link {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let mut catalog = Catalog::open_repo(repo).expect("catalog");
        let (head, _, at) = catalog.anchor_heads(anchor).expect("heads").pop().expect("head");
        let at = at.saturating_add(100);
        let base = catalog.anchor_value(anchor).expect("value").expect("value");
        let t = scratch.path().join(format!("elsewhere-{}", N.fetch_add(1, Ordering::Relaxed)));
        crate::export::get(&catalog, &base, &t).expect("get");
        for (name, data) in changes {
            match data {
                Some(data) => std::fs::write(t.join(name), data).expect("write"),
                None => std::fs::remove_file(t.join(name)).expect("remove"),
            }
        }
        let importer = Importer { hidden: true, ..Importer::default() };
        let value = AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let set = crate::claim::Set::new([anchor.clone()], value, at).expect("set").after(Some(vec![head]));
        catalog.put_claim(&crate::claim::Claim::Set(set)).expect("put")
    }

    /// Asked to (`hk overlay rm`), the mount lets go of an anchor's work
    /// directory once it can, and the anchor's what it was.
    #[test]
    fn the_mount_lets_go_of_a_work_directory_when_asked() {
        let scratch = Scratch::new("mount-let-go");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"written");
        soup.commit();
        let work = repo.join("work").join(anchor.to_string());
        assert!(work.exists(), "written, it has a work directory");
        let asked = repo.join("work").join(format!("{}{anchor}", crate::store::overlay::LET_GO));
        std::fs::write(&asked, b"").expect("ask");
        soup.commit();
        assert!(!work.exists() && !asked.exists(), "let go of, as asked");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"written");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/a")), b"first");
    }

    /// An anchor let go of (`hk anchor rm`) has its work directory let go
    /// of too, once nothing's in it, and isn't committed again, which
    /// would hold it again: a mount that started after once tried to
    /// every 50 s for good, its last value having been collected.
    #[test]
    fn an_anchor_let_go_of_has_its_work_directory_let_go_of() {
        let scratch = Scratch::new("mount-anchor-rm");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"written");
        soup.commit();
        let work = repo.join("work").join(anchor.to_string());
        assert!(work.exists(), "written, it has a work directory");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        catalog.drop_anchor(&anchor).expect("drop").expect("tomb");
        let sets = catalog.anchor_heads(&anchor).expect("heads").len();
        drop(catalog);
        // As when it's next mounted
        drop(soup);
        let opened = repo.clone();
        let again = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        again.committer.recover();
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        assert_eq!((sets, catalog.anchor_value(&anchor).expect("value")), (0, None), "not held again");
        assert!(!work.exists(), "its work directory's gone");
        assert!(!catalog.mounts().expect("mounts").iter().any(|mount| mount.anchor == anchor), "and its overlay with it");
        // Nor is anything of it left to commit
        assert!(again.committer.is_settled(&anchor));
    }

    /// What's been set elsewhere is what's written to, as soon as it shows,
    /// though nothing's looked since: an edit of what's seen isn't a conflict.
    #[test]
    fn an_edit_is_of_what_was_seen_not_what_was_committed_here() {
        let scratch = Scratch::new("mount-elsewhere-seen");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"first");
        set_elsewhere(&scratch, &repo, &anchor, &[("page", Some(b"second"))]);
        // No commit's been through to notice
        let path = format!("anchors/{anchor}/page");
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("page")).expect("create");
        soup.write(fh, 0, b"third").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(read(&soup, &path), b"third");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        assert_eq!(catalog.anchor_heads(&anchor).expect("heads").len(), 1, "not a fork");
        assert!(!names(&soup, &format!("anchors/{anchor}")).iter().any(|name| name.contains("conflict")));
    }

    /// Written here but not committed when another device's set arrives, on
    /// another file: both are kept, as a fork that merges.
    #[test]
    fn whats_being_written_merges_with_a_change_from_elsewhere() {
        let scratch = Scratch::new("mount-elsewhere-dirty");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "mine", b"before");
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("new here")).expect("create");
        soup.write(fh, 0, b"written here").expect("write");
        soup.release(fh);
        set_elsewhere(&scratch, &repo, &anchor, &[("theirs", Some(b"written there"))]);
        soup.commit();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/new here")), b"written here");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/theirs")), b"written there");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/mine")), b"before");
        // And what's merged is what it is everywhere
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let value = catalog.anchor_value(&anchor).expect("value").expect("value");
        assert_eq!(read(&soup, &format!("cid/{value}/new here")), b"written here");
        assert_eq!(read(&soup, &format!("cid/{value}/theirs")), b"written there");
    }

    /// The same file changed on both sides is a conflict, with neither lost.
    #[test]
    fn whats_being_written_conflicts_with_the_same_file_changed_elsewhere() {
        let scratch = Scratch::new("mount-elsewhere-conflict");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"to start");
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("page")).expect("create");
        soup.write(fh, 0, b"mine").expect("write");
        soup.release(fh);
        set_elsewhere(&scratch, &repo, &anchor, &[("page", Some(b"theirs"))]);
        soup.commit();
        let names_now = names(&soup, &format!("anchors/{anchor}"));
        let conflict = names_now.iter().find(|name| name.contains("conflict")).expect("a conflict").clone();
        let both = [read(&soup, &format!("anchors/{anchor}/page")), read(&soup, &format!("anchors/{anchor}/{conflict}"))];
        assert!(both.contains(&b"mine".to_vec()) && both.contains(&b"theirs".to_vec()), "{both:?}");
    }

    /// A file open to write stays what it is till it's closed, then settles.
    #[test]
    fn a_file_open_to_write_isnt_let_go_of_under_it() {
        let scratch = Scratch::new("mount-elsewhere-open");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"to start");
        let file = ino(&soup, &format!("anchors/{anchor}/page")).expect("page").ino.0;
        let fh = soup.open(file, true, false).expect("open");
        set_elsewhere(&scratch, &repo, &anchor, &[("theirs", Some(b"written there"))]);
        soup.commit();
        soup.write(fh, 0, b"STILL").expect("write");
        soup.fsync(fh, false).expect("sync");
        assert_eq!(soup.read_handle(fh, 0, 100).expect("handle").expect("read"), b"STILLart");
        soup.release(fh);
        soup.commit();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"STILLart", "it wasn't lost");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/theirs")), b"written there");
    }

    /// Whatever's let go of, every version's still whole, and the work
    /// directory's gone from what it shadowed.
    #[test]
    fn letting_go_of_a_work_directory_keeps_every_version_whole() {
        let scratch = Scratch::new("mount-elsewhere-history");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"first");
        save(&soup, &anchor, "page", b"second");
        let work = work_path(&repo.join("work"), &anchor, Path::new("page"));
        set_elsewhere(&scratch, &repo, &anchor, &[("page", Some(b"third"))]);
        soup.commit();
        assert!(!work.exists(), "it's only what the anchor says now");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let history = catalog.anchor_history(&anchor).expect("history");
        assert_eq!(history.len(), 4);
        let mut seen = Vec::new();
        for (n, (_, value)) in history.iter().enumerate() {
            let out = scratch.path().join(format!("version-{n}"));
            crate::export::get(&catalog, value, &out).unwrap_or_else(|e| panic!("version {n}: {e}"));
            seen.push(std::fs::read(out.join("page")).ok());
        }
        assert_eq!(seen, [None, Some(b"first".to_vec()), Some(b"second".to_vec()), Some(b"third".to_vec())]);
    }

    /// An overlay from before they said what they're over is taken to be over
    /// what this device last said, which is what it committed.
    #[test]
    fn an_overlay_from_before_bases_catches_up() {
        let scratch = Scratch::new("mount-elsewhere-legacy");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"mine");
        // Another device of the user's sets it, as this hasn't
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let root = catalog.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
        let other = crate::keys::Key::generate().expect("key");
        catalog.certify(&root, &other.id()).expect("certify");
        let (head, _, at) = catalog.anchor_heads(&anchor).expect("heads").pop().expect("head");
        let t = scratch.path().join("theirs");
        crate::export::get(&catalog, &catalog.anchor_value(&anchor).expect("value").expect("value"), &t).expect("get");
        std::fs::write(t.join("page"), b"theirs").expect("write");
        let importer = Importer { hidden: true, ..Importer::default() };
        let value = AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let set = crate::claim::Claim::Set(crate::claim::Set::new([anchor.clone()], value, at + 100).expect("set").after(Some(vec![head])));
        catalog.put_block(&set.block(), CidVersion::V1).expect("put");
        let sign = crate::claim::Claim::Sign(crate::claim::Sign::new(&other, [set.cid()], None, at + 100).expect("sign"));
        catalog.put_block(&sign.block(), CidVersion::V1).expect("put");
        drop(catalog);
        rusqlite::Connection::open(repo.join("blocks.db")).expect("db").execute("DELETE FROM overlay_bases", []).expect("forget");
        // As when it's next mounted
        drop(soup);
        let opened = repo.clone();
        let again = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        again.committer.recover();
        assert_eq!(read(&again, &format!("anchors/{anchor}/page")), b"theirs");
    }

    /// An anchor that's a file settles too.
    #[test]
    fn a_file_anchor_set_elsewhere_shows() {
        let scratch = Scratch::new("mount-elsewhere-file");
        let repo = scratch.path().join("repo");
        std::fs::write(scratch.path().join("abc.txt"), "before").expect("write");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let first: Link = AnyCid::V1(Importer::default().add_path(&scratch.path().join("abc.txt"), &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &first).expect("set");
        drop(catalog);
        let opened = repo.clone();
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        let file = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let fh = soup.open(file, true, true).expect("open");
        soup.write(fh, 0, b"mine").expect("write");
        soup.release(fh);
        soup.commit();
        std::fs::write(scratch.path().join("abc.txt"), "theirs").expect("write");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let mut sink = Catalog::open_repo(&repo).expect("catalog");
        let theirs: Link = AnyCid::V1(Importer::default().add_path(&scratch.path().join("abc.txt"), &mut sink, &mut |_, _| {}).expect("import").expect("root").cid);
        catalog.set_anchor(&anchor, &theirs).expect("set");
        soup.commit();
        assert_eq!(soup.read(file, 0, 100).expect("read"), b"theirs");
    }

    /// Write a file through the mount and commit it.
    fn save(soup: &Soup, anchor: &Link, name: &str, data: &[u8]) {
        let dir = ino(soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new(name)).expect("create");
        soup.write(fh, 0, data).expect("write");
        soup.release(fh);
        soup.commit();
    }

    /// What the rules skip stays in the work directory alone, never
    /// committed, so it's still there once the mount's in step with a set
    /// from elsewhere: ten partial downloads went so on 2026-12-29.
    #[test]
    fn what_the_rules_skip_outlasts_a_set_from_elsewhere() {
        let scratch = Scratch::new("mount-elsewhere-skipped");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, crate::rules::FILE, b"*.part skip\n");
        soup.commit();
        save(&soup, &anchor, "film.mkv.part", b"half a film");
        soup.commit();
        set_elsewhere(&scratch, &repo, &anchor, &[("theirs", Some(b"written there"))]);
        soup.commit();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/theirs")), b"written there", "in step");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/film.mkv.part")), b"half a film", "and what was skipped kept");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let value = catalog.anchor_value(&anchor).expect("value").expect("value");
        assert!(!names(&soup, &format!("cid/{value}")).contains(&"film.mkv.part".to_owned()), "still not committed");
    }

    /// What another device sets isn't hidden by, or lost to, what this one
    /// committed before: there's no fork, so nothing to merge.
    #[test]
    fn a_change_from_elsewhere_shows_and_isnt_undone() {
        let scratch = Scratch::new("mount-elsewhere-edit");
        let (soup, anchor, repo) = writable(&scratch);
        save(&soup, &anchor, "page", b"mine");
        save(&soup, &anchor, "gone", b"going");
        set_elsewhere(&scratch, &repo, &anchor, &[("page", Some(b"theirs")), ("gone", None)]);
        soup.commit();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"theirs", "what it is");
        assert!(ino(&soup, &format!("anchors/{anchor}/gone")).is_err(), "and what it isn't");

        save(&soup, &anchor, "other", b"another file");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"theirs", "not undone by writing something else");
        assert!(ino(&soup, &format!("anchors/{anchor}/gone")).is_err(), "nor brought back");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let value = catalog.anchor_value(&anchor).expect("value").expect("value");
        assert_eq!(names(&soup, &format!("cid/{value}")), ["a", "big", "dir", "other", "page"]);
    }

    /// Forked, the mount shows the merge like everywhere else, and settling
    /// it loses neither side.
    #[test]
    fn a_merge_shows_over_what_was_committed_here() {
        let scratch = Scratch::new("mount-elsewhere-merge");
        let (soup, anchor, repo) = writable(&scratch);
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let (start, _, at) = catalog.anchor_heads(&anchor).expect("heads").pop().expect("head");
        let base = catalog.anchor_value(&anchor).expect("value").expect("value");
        drop(catalog);
        save(&soup, &anchor, "page", b"mine");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let t = scratch.path().join("theirs");
        crate::export::get(&catalog, &base, &t).expect("get");
        std::fs::write(t.join("page"), b"theirs").expect("write");
        let importer = Importer { hidden: true, ..Importer::default() };
        let value = AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let set = crate::claim::Set::new([anchor.clone()], value, at + 100).expect("set").after(Some(vec![start]));
        catalog.put_claim(&crate::claim::Claim::Set(set)).expect("put");
        let merged = catalog.anchor_shown(&anchor).expect("value").expect("value");
        drop(catalog);
        soup.commit();
        let names_now = names(&soup, &format!("anchors/{anchor}"));
        assert_eq!(names_now, names(&soup, &format!("cid/{merged}")), "the merge");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), read(&soup, &format!("cid/{merged}/page")), "and what it says");

        save(&soup, &anchor, "other", b"settled");
        let conflict = names_now.iter().find(|name| name.contains("conflict")).expect("a conflict").clone();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"theirs");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/{conflict}")), b"mine");
    }

    /// A conflict's shown beside its name, but isn't stored; it stays shown
    /// while other things are saved, and deleting the version beside it
    /// resolves it to the latest, everywhere.
    #[test]
    fn a_conflict_is_shown_till_its_resolved() {
        let scratch = Scratch::new("mount-conflict");
        let (soup, anchor, repo) = writable(&scratch);
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let (start, _, at) = catalog.anchor_heads(&anchor).expect("heads").pop().expect("head");
        let base = catalog.anchor_value(&anchor).expect("value").expect("value");
        drop(catalog);
        save(&soup, &anchor, "page", b"mine");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let t = scratch.path().join("theirs");
        crate::export::get(&catalog, &base, &t).expect("get");
        std::fs::write(t.join("page"), b"theirs").expect("write");
        let importer = Importer { hidden: true, ..Importer::default() };
        let value = AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let set = crate::claim::Set::new([anchor.clone()], value, at + 100).expect("set").after(Some(vec![start]));
        catalog.put_claim(&crate::claim::Claim::Set(set)).expect("put");
        drop(catalog);
        // Seeing the fork, with nothing changed here, says nothing: no set
        // only to merge, which two devices would each make
        soup.commit();
        let heads = |repo: &std::path::Path| Catalog::open_repo(repo).expect("catalog").anchor_heads(&anchor).expect("heads").len();
        assert_eq!(heads(&repo), 2, "still forked");

        // Shown beside it, and still, once something else is saved, which
        // goes on from both
        save(&soup, &anchor, "other", b"settled");
        assert_eq!(heads(&repo), 1);
        let conflict = names(&soup, &format!("anchors/{anchor}")).into_iter().find(|name| name.contains("conflict")).expect("a conflict");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"theirs");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/{conflict}")), b"mine");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let stored = catalog.anchor_value(&anchor).expect("value").expect("value");
        assert!(!crate::export::list(&catalog, &stored).expect("list").iter().any(|entry| entry.name.starts_with(b"page (conflict")), "not stored");
        assert_eq!(catalog.anchor_view(&anchor).expect("view").expect("view").state.in_conflict().count(), 1);
        drop(catalog);

        // Deleting the version beside it keeps the latest, and says so
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        soup.unlink(dir, OsStr::new(&conflict)).expect("unlink");
        soup.commit();
        assert!(!names(&soup, &format!("anchors/{anchor}")).iter().any(|name| name.contains("conflict")));
        assert_eq!(read(&soup, &format!("anchors/{anchor}/page")), b"theirs");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        assert_eq!(catalog.anchor_view(&anchor).expect("view").expect("view").state.in_conflict().count(), 0, "resolved");
    }

    /// A file opened to read goes on reading what it was, whatever's saved
    /// over it, before and after anything of it's in the work directory.
    #[test]
    fn whats_open_to_read_stays_as_it_was_when_replaced() {
        let scratch = Scratch::new("mount-pinned");
        let (soup, anchor, _repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let a = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        let save = |text: &[u8]| {
            let (_, fh) = soup.create(dir, OsStr::new(".a.tmp")).expect("create");
            soup.write(fh, 0, text).expect("write");
            soup.release(fh);
            soup.rename(dir, OsStr::new(".a.tmp"), dir, OsStr::new("a"), false).expect("rename");
        };

        // Only what the anchor had, so far
        let reading = soup.open(a, false, false).expect("open");
        assert_ne!(reading, 0);
        save(b"second");
        assert_eq!(soup.read_handle(reading, 0, 100).expect("handle"), Ok(b"first".to_vec()));
        soup.release(reading);
        assert_eq!(soup.read_handle(reading, 0, 100), None, "and it's let go of");

        // In the work directory now
        let current = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        let reading = soup.open(current, false, false).expect("open");
        save(b"third");
        assert_eq!(soup.read_handle(reading, 0, 100).expect("handle"), Ok(b"second".to_vec()));
        soup.release(reading);

        // What was replaced isn't what's there, which is told from it, and
        // nothing's taken for it when what it's at moves on
        let newest = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        assert_ne!(current, newest);
        assert!(!soup.inodes().is_current(current));
        assert!(soup.inodes().is_current(newest));
        soup.rename(dir, OsStr::new("a"), dir, OsStr::new("moved"), false).expect("rename");
        assert_eq!(ino(&soup, &format!("anchors/{anchor}/moved")).expect("moved").ino.0, newest);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/moved")), b"third");
    }

    #[test]
    fn versions_written_over_are_kept_as_deltas() {
        let scratch = Scratch::new("mount-deltas");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let version = |n: usize| -> Vec<u8> { (0..3000).flat_map(|i| format!("line {i}{}\n", if i == n * 100 { " edited" } else { "" }).into_bytes()).collect() };
        let (_, fh) = soup.create(dir, OsStr::new("doc")).expect("create");
        soup.write(fh, 0, &version(0)).expect("write");
        soup.release(fh);
        soup.commit();
        for n in 1..4 {
            let fh = soup.open(ino(&soup, &format!("anchors/{anchor}/doc")).expect("doc").ino.0, true, true).expect("open");
            soup.write(fh, 0, &version(n)).expect("write");
            soup.release(fh);
            soup.commit();
        }
        // The first two on the one after each, the third whole, and the
        // fourth whole too, out of the work directory once committed
        let db = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
        let (deltas, whole, kept): (i64, i64, i64) = db.query_row("SELECT count(base), count(*) - count(base), sum(length(data)) FROM delta_blocks", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).expect("rows");
        assert_eq!((deltas, whole), (2, 2));
        assert!(kept < i64::try_from(version(0).len().saturating_mul(2)).expect("len"), "{kept} bytes kept");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let history = catalog.anchor_history(&anchor).expect("history");
        assert_eq!(history.len(), 5, "set, then four commits");
        for (n, (_, value)) in history.iter().skip(1).enumerate() {
            let out = scratch.path().join(format!("out-{n}"));
            crate::export::get(&catalog, value, &out).unwrap_or_else(|e| panic!("{value} isn't whole: {e}"));
            assert_eq!(std::fs::read(out.join("doc")).expect("doc"), version(n), "version {n}");
        }
    }

    /// A big file committed isn't copied: it's moved into the shards as it
    /// is, kept whole, and moving or removing it then changes only marks.
    /// Unless something has it open to write, which would write what's
    /// kept: it stays in the work directory, and removed, it's copied.
    #[test]
    fn whats_committed_is_moved_to_be_kept_not_copied() {
        let scratch = Scratch::new("mount-keep-whole");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let big = |seed: u8| -> Vec<u8> {
            let mut state = u32::from(seed).wrapping_mul(2_654_435_761).wrapping_add(1);
            (0..3 * 1024 * 1024).map(|_| { state ^= state << 13; state ^= state >> 17; state ^= state << 5; state.to_le_bytes()[0] }).collect()
        };
        let write = |name: &str, data: &[u8]| {
            let (_, fh) = soup.create(dir, OsStr::new(name)).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };
        let copied = || -> i64 {
            let db = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
            db.query_row("SELECT count(*) FROM delta_blocks", [], |row| row.get(0)).expect("rows")
        };
        let kept = || -> usize {
            fn files(dir: &Path, out: &mut Vec<PathBuf>) {
                for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) { files(&entry.path(), out) } else { out.push(entry.path()) }
                }
            }
            let mut found = Vec::new();
            files(&repo.join("shards"), &mut found);
            found.iter().filter(|path| std::fs::metadata(path).is_ok_and(|meta| meta.len() == 3 * 1024 * 1024)).count()
        };
        write("a", &big(1));
        write("b", &big(2));
        write("c", &big(3));
        // Open to write as it's committed, so it stays in the work directory
        let writing = soup.open(ino(&soup, &format!("anchors/{anchor}/c")).expect("c").ino.0, true, false).expect("open");
        soup.commit();
        assert_eq!((copied(), kept()), (0, 2), "committed, moved into the shards as they are");
        assert!(soup.work_path(&anchor, Path::new("c")).expect("work").exists(), "open to write, it stays");

        soup.rename(dir, OsStr::new("a"), dir, OsStr::new("moved"), false).expect("rename");
        soup.commit();
        soup.unlink(dir, OsStr::new("moved")).expect("unlink");
        soup.commit();
        assert_eq!((copied(), kept()), (0, 2), "moved and gone, by marks alone");
        let fh = soup.open(ino(&soup, &format!("anchors/{anchor}/b")).expect("b").ino.0, true, true).expect("open");
        soup.write(fh, 0, b"short").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(kept(), 2, "what's written over stays as it was kept");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/b")), b"short");

        let copied_before = copied();
        soup.unlink(dir, OsStr::new("c")).expect("unlink");
        assert!(copied() > copied_before, "copied, as what has it open could write it");
        assert_eq!(kept(), 2);
        soup.release(writing);
        soup.commit();

        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let history = catalog.anchor_history(&anchor).expect("history");
        let first = &history.iter().find(|(_, value)| crate::export::list(&catalog, value).is_ok_and(|entries| entries.iter().any(|entry| entry.name == b"c") && entries.iter().any(|entry| entry.name == b"a"))).expect("the first commit").1;
        let out = scratch.path().join("out");
        crate::export::get(&catalog, first, &out).unwrap_or_else(|e| panic!("{first} isn't whole: {e}"));
        for (name, seed) in [("a", 1), ("b", 2), ("c", 3)] {
            assert!(std::fs::read(out.join(name)).expect("read") == big(seed), "{name} as it was");
        }

        // What was copied after all is kept whole later, the same; and the
        // anchor's first big file, imported a block a leaf
        let rehomed = catalog.rehome(u64::MAX).expect("rehome");
        assert_eq!((rehomed.files, rehomed.bytes), (2, 3 * 1024 * 1024 + 3_000_000));
        assert_eq!((copied(), kept()), (1, 3), "c kept whole, and b's too short to be");
        assert_eq!(catalog.rehome(u64::MAX).expect("again"), crate::store::Rehomed::default());
        let again = scratch.path().join("again");
        crate::export::get(&catalog, first, &again).unwrap_or_else(|e| panic!("{first} isn't whole after: {e}"));
        assert!(std::fs::read(again.join("c")).expect("read") == big(3), "c as it was");
    }

    #[test]
    fn every_version_committed_stays_whole() {
        let scratch = Scratch::new("mount-history");
        let (soup, anchor, repo) = writable(&scratch);
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let write = |parent: u64, name: &str, data: &[u8]| {
            let (_, fh) = soup.create(parent, OsStr::new(name)).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };
        let big: Vec<u8> = (0..2_500_000u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
        write(dir, "note", b"first");
        write(dir, "big", &big);
        soup.mkdir(dir, OsStr::new("folder")).expect("mkdir");
        let folder = ino(&soup, &format!("anchors/{anchor}/folder")).expect("folder").ino.0;
        write(folder, "inner", b"inside");
        soup.commit();
        // Changed in place, as a database does
        let fh = soup.open(ino(&soup, &format!("anchors/{anchor}/note")).expect("note").ino.0, true, false).expect("open");
        soup.write(fh, 0, b"FIRST").expect("write");
        soup.release(fh);
        let fh = soup.open(ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0, true, false).expect("open");
        soup.write(fh, 1_500_000, b"changed").expect("write");
        soup.release(fh);
        soup.commit();
        // Saved over by a rename, as an editor does; a directory moved
        write(dir, ".note.swp", b"second");
        soup.rename(dir, OsStr::new(".note.swp"), dir, OsStr::new("note"), false).expect("rename");
        soup.rename(dir, OsStr::new("folder"), dir, OsStr::new("moved"), false).expect("rename");
        soup.commit();
        // Cut short, then gone
        soup.truncate(ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0, None, 10).expect("truncate");
        soup.commit();
        soup.unlink(dir, OsStr::new("note")).expect("unlink");
        soup.unlink(dir, OsStr::new("big")).expect("unlink");
        soup.commit();

        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let history = catalog.anchor_history(&anchor).expect("history");
        assert_eq!(history.len(), 6, "set, then five commits");
        for (at, value) in &history {
            let out = scratch.path().join(format!("out-{at}-{value}"));
            crate::export::get(&catalog, value, &out).unwrap_or_else(|e| panic!("{value} isn't whole: {e}"));
        }
        let read_at = |value: &Link, path: &str| std::fs::read(scratch.path().join(format!("out-{}-{value}", history.iter().find(|(_, v)| v == value).expect("value").0)).join(path)).expect(path);
        let [_, (_, one), (_, two), (_, three), (_, four), _] = &history[..] else {
            panic!("{history:?}");
        };
        assert_eq!(read_at(one, "note"), b"first");
        assert_eq!(read_at(one, "big"), big);
        assert_eq!(read_at(one, "folder/inner"), b"inside");
        assert_eq!(read_at(two, "note"), b"FIRST");
        assert_eq!(read_at(two, "big").get(1_500_000..1_500_007), Some(b"changed".as_slice()));
        assert_eq!(read_at(three, "note"), b"second");
        assert_eq!(read_at(three, "moved/inner"), b"inside");
        assert_eq!(read_at(four, "big").len(), 10);
    }

    /// A soup whose top's never been committed heeds the rules its file will
    /// start as, before the file's there; once it's committed, the file.
    #[test]
    fn a_new_soup_heeds_its_first_rules_before_they_re_written() {
        let scratch = Scratch::new("mount-first-rules");
        let repo = scratch.path().join("repo");
        drop(Catalog::open_repo(&repo).expect("catalog"));
        let opened = repo.clone();
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        // Every directory at the top is an anchor: what's below one says
        let notes = soup.mkdir(ROOT, OsStr::new("notes")).expect("mkdir").ino.0;
        let detached = |name: &str| {
            soup.mkdir(notes, OsStr::new(name)).expect("mkdir");
            soup.resolve_kept(notes, OsStr::new(name)).expect("kept").kind == FileType::Symlink
        };
        assert!(detached(".obsidian"), "an application's state is an anchor of its own before the rules file's there");
        assert!(!detached("plain"));
        soup.commit();
        assert_eq!(read(&soup, crate::rules::FILE), crate::rules::FIRST.as_bytes());
        let (_, fh) = soup.create(ROOT, OsStr::new(crate::rules::FILE)).expect("create");
        soup.write(fh, 0, b"# none\n").expect("write");
        soup.release(fh);
        assert!(!detached(".git"), "once the top's committed, its file's what's heeded");
    }

    #[test]
    fn rules_detach_what_applications_keep_state_in() {
        let scratch = Scratch::new("mount-rules");
        let (soup, anchor, repo) = writable(&scratch);
        first_rules(&scratch, &repo);
        let at = |path: &str| ino(&soup, path).unwrap_or_else(|e| panic!("{path}: {e:?}"));
        let detached = |parent: u64, name: &str| -> bool {
            let kept = soup.resolve_kept(parent, OsStr::new(name)).expect("kept");
            let shown = soup.resolve(parent, OsStr::new(name)).expect("shown");
            assert_eq!(shown.kind, FileType::Directory, "{name}");
            kept.kind == FileType::Symlink
        };
        let top = at(&format!("anchors/{anchor}")).ino.0;
        let write = |parent: u64, name: &str, data: &[u8]| {
            let (_, fh) = soup.create(parent, OsStr::new(name)).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };

        // By a new soup's rules: an application's state is an anchor of its own
        let made = soup.mkdir(top, OsStr::new(".obsidian")).expect("mkdir");
        assert_eq!(made.kind, FileType::Directory);
        assert!(detached(top, ".obsidian"));
        write(made.ino.0, "workspace.json", b"{}");
        soup.commit();
        let was = value(&repo, &anchor);
        let fh = soup.open(at(&format!("anchors/{anchor}/.obsidian/workspace.json")).ino.0, true, false).expect("open");
        soup.write(fh, 0, b"[]").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(value(&repo, &anchor), was, "what's detached changes, not what it's in");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/.obsidian/workspace.json")), b"[]");
        soup.mkdir(top, OsStr::new("plain")).expect("mkdir");
        assert!(!detached(top, "plain"));

        // A directory's rules say over the built-in ones, below it
        write(at(&format!("anchors/{anchor}/dir")).ino.0, ".souprules", b"cache/ detach\n.obsidian/ inline # kept in\n");
        let dir = at(&format!("anchors/{anchor}/dir")).ino.0;
        soup.mkdir(dir, OsStr::new(".obsidian")).expect("mkdir");
        assert!(!detached(dir, ".obsidian"));
        soup.mkdir(at(&format!("anchors/{anchor}/dir/deep")).ino.0, OsStr::new("cache")).expect("mkdir");
        assert!(detached(at(&format!("anchors/{anchor}/dir/deep")).ino.0, "cache"), "a name anywhere below");
        soup.mkdir(top, OsStr::new("cache")).expect("mkdir");
        assert!(!detached(top, "cache"), "not above");

        // The root's rules, through mount points, and for one application
        soup.mkdir(ROOT, OsStr::new("wiki")).expect("mkdir");
        write(ROOT, ".souprules", b"wiki/notes/ detach\nscratch/ detach app=obsidian\n");
        let wiki = at("wiki").ino.0;
        soup.mkdir(wiki, OsStr::new("notes")).expect("mkdir");
        assert!(detached(wiki, "notes"), "a path through the mount point");
        soup.mkdir(at("wiki/notes").ino.0, OsStr::new("notes")).expect("mkdir");
        assert!(!detached(at("wiki/notes").ino.0, "notes"), "a path, not a name");
        soup.mkdir_by(wiki, OsStr::new("scratch"), Some("obsidian")).expect("mkdir");
        assert!(detached(wiki, "scratch"));
        soup.mkdir_by(at("wiki/notes").ino.0, OsStr::new("scratch"), Some("bash")).expect("mkdir");
        assert!(!detached(at("wiki/notes").ino.0, "scratch"));
    }

    #[test]
    fn rules_say_how_many_copies_of_what_can_be_made_again() {
        use crate::store::BlockIndex as _;
        let scratch = Scratch::new("mount-copies");
        let (soup, anchor, repo) = writable(&scratch);
        Catalog::open_repo(&repo).expect("catalog").keep(&anchor).expect("keep");
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let write = |parent: u64, name: &str, data: &[u8]| {
            let (_, fh) = soup.create(parent, OsStr::new(name)).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };
        write(top, ".souprules", b"__pycache__/ copies=1\n");
        let cache = soup.mkdir(top, OsStr::new("__pycache__")).expect("mkdir").ino.0;
        assert_eq!(soup.resolve_kept(top, OsStr::new("__pycache__")).expect("kept").kind, FileType::Symlink, "an anchor of its own");
        write(cache, "mod.pyc", b"compiled");
        write(top, "mod.py", b"source");
        soup.commit();
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let wanted = |data: &[u8]| {
            let block: Block = Block::hash(crate::cid::Cidv1Spec::default(), data.into());
            let key = block.cid().multihash();
            assert!(catalog.has(key).expect("has"));
            catalog.copies_wanted(key, 2).expect("copies")
        };
        assert_eq!(wanted(b"compiled"), Some(1), "made again easily");
        assert_eq!(wanted(b"source"), Some(2), "as the mesh runs");
    }

    #[test]
    fn rules_say_how_often_an_anchor_is_committed() {
        let scratch = Scratch::new("mount-pace");
        let (soup, _, repo) = writable(&scratch);
        let (_, fh) = soup.create(ROOT, OsStr::new(".souprules")).expect("create");
        soup.write(fh, 0, b".obsidian/ pace=1m").expect("write");
        soup.release(fh);
        soup.commit();
        let state = soup.mkdir(ROOT, OsStr::new(".obsidian")).expect("mkdir").ino.0;
        let made = match soup.inode(state).expect("inode") {
            Inode::Path(anchor, _, _) => anchor,
            inode => panic!("{inode:?}"),
        };
        let later = |secs| std::time::Instant::now() + Duration::from_secs(secs);
        let commit = |secs| soup.committer.commit_as_of(&mut Catalog::open_repo(&repo).expect("catalog"), false, later(secs));
        let write = |data: &[u8]| {
            let (_, fh) = soup.create(state, OsStr::new("workspace.json")).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };
        write(b"one");
        commit(2);
        let one = value(&repo, &made);
        write(b"two");
        commit(30);
        assert_eq!(value(&repo, &made), one, "not a minute since");
        commit(63);
        assert_ne!(value(&repo, &made), one);
    }

    #[test]
    fn a_forked_anchor_shows_merged_and_writing_settles_it() {
        let scratch = Scratch::new("mount-fork");
        let (soup, anchor, repo) = writable(&scratch);
        // Two devices' changes, each replacing what it was
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let (start, _, at) = catalog.anchor_heads(&anchor).expect("heads").pop().expect("head");
        let base = catalog.anchor_value(&anchor).expect("value").expect("value");
        let mut heads = Vec::new();
        for (name, data, later) in [("one", b"from one".as_slice(), 1), ("two", b"from two".as_slice(), 2)] {
            let t = scratch.path().join(name);
            crate::export::get(&catalog, &base, &t).expect("get");
            std::fs::write(t.join(name), data).expect("write");
            let importer = Importer { hidden: true, ..Importer::default() };
            let value = AnyCid::V1(importer.add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
            let set = crate::claim::Set::new([anchor.clone()], value, at + later).expect("set").after(Some(vec![start.clone()]));
            heads.push(catalog.put_claim(&crate::claim::Claim::Set(set)).expect("put"));
        }
        drop(catalog);
        assert_eq!(names(&soup, &format!("anchors/{anchor}")), ["a", "big", "dir", "one", "two"], "both devices' files");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/one")), b"from one");

        // Written to, it's set in place of both
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("three")).expect("create");
        soup.write(fh, 0, b"after").expect("write");
        soup.release(fh);
        soup.commit();
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let now = catalog.anchor_heads(&anchor).expect("heads");
        assert_eq!(now.len(), 1, "settled");
        assert_eq!(names(&soup, &format!("cid/{}", now[0].1)), ["a", "big", "dir", "one", "three", "two"]);
        let mut prev = heads;
        prev.sort_by_key(Link::to_bytes);
        let set = catalog.sets_of(&anchor).expect("sets").pop().expect("set");
        assert_eq!(set.3.as_deref(), Some(prev.as_slice()), "naming both heads");
    }

    #[test]
    fn whats_only_elsewhere_is_fetched_to_commit_over_and_merge() {
        use crate::store::BlockIndex as _;
        let scratch = Scratch::new("mount-elsewhere");
        let (here, there) = (scratch.path().join("here"), scratch.path().join("there"));
        // What the anchor is, and another device's fork of it, are there
        let mut far = Catalog::open_repo(&there).expect("catalog");
        let t = scratch.path().join("t");
        std::fs::create_dir_all(t.join("sub")).expect("mkdir");
        std::fs::write(t.join("sub/old"), "old").expect("write");
        let base = AnyCid::V1(Importer::default().add_path(&t, &mut far, &mut |_, _| {}).expect("import").expect("root").cid);
        std::fs::write(t.join("theirs"), "theirs").expect("write");
        let theirs = AnyCid::V1(Importer::default().add_path(&t, &mut far, &mut |_, _| {}).expect("import").expect("root").cid);
        drop(far);
        let catalog = Catalog::open_repo(&here).expect("catalog");
        let anchor = catalog.new_anchor().expect("anchor");
        let start = catalog.set_anchor(&anchor, &base).expect("set");
        assert!(!catalog.has(base.multihash()).expect("has"), "not here");
        drop(catalog);
        let asked = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&asked);
        let (from, to) = (there, here.clone());
        let fetcher: Fetcher = Box::new(move |cids: &[Link]| {
            counted.fetch_add(1, Ordering::Relaxed);
            let (far, near) = (Catalog::open_repo(&from).expect("there"), Catalog::open_repo(&to).expect("here"));
            for cid in cids {
                if let Some(block) = far.get_block(cid).expect("get") {
                    near.put_block(&block, CidVersion::V1).expect("put");
                }
            }
            true
        });
        let opened = here.clone();
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&opened)), Some(fetcher)).writable(here.join("work"));

        // Written to over what's only there, and committed
        let dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("mine")).expect("create");
        soup.write(fh, 0, b"mine").expect("write");
        soup.release(fh);
        soup.commit();
        let catalog = Catalog::open_repo(&here).expect("catalog");
        let (_, value, at) = catalog.anchor_heads(&anchor).expect("heads").pop().expect("head");
        assert_ne!(value, base, "committed");
        assert_eq!(names(&soup, &format!("cid/{value}")), ["mine", "sub"]);

        // Forked by a set whose value's only there: merged all the same
        let set = crate::claim::Set::new([anchor.clone()], theirs, at + 1).expect("set").after(Some(vec![start]));
        catalog.put_claim(&crate::claim::Claim::Set(set)).expect("put");
        drop(catalog);
        assert_eq!(names(&soup, &format!("anchors/{anchor}")), ["mine", "sub", "theirs"]);
        assert!(asked.load(Ordering::Relaxed) > 0);
    }

    /// A file's mode and mtime, as it's made with or as `chmod` and `touch`
    /// set them, are shown, kept as it's committed, and shown from what's
    /// kept: of a file made, and of ones the anchor had, small and big,
    /// never written. A mode never said is the default.
    #[test]
    fn a_files_mode_and_mtime_are_kept_and_shown() {
        let scratch = Scratch::new("mount-modes");
        let (soup, anchor, repo) = writable(&scratch);
        let at = |path: &str| ino(&soup, &format!("anchors/{anchor}/{path}")).expect("path");
        let then = std::time::UNIX_EPOCH.checked_add(Duration::new(1_700_000_000, 5)).expect("time");
        let (made, fh) = soup.create_with(at("").ino.0, OsStr::new("run.sh"), 0o750).expect("create");
        assert_eq!(made.perm, 0o750);
        soup.write(fh, 0, b"#!/bin/sh").expect("write");
        soup.release(fh);
        soup.set_meta(at("a").ino.0, Some(0o640), Some(then)).expect("chmod");
        soup.set_meta(at("big").ino.0, None, Some(then)).expect("touch");
        assert_eq!((at("a").perm, at("a").mtime), (0o640, then));
        assert_eq!((at("big").perm, at("big").mtime), (0o644, then));
        soup.commit();

        let opened = repo.clone();
        let shown = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None);
        let kept = |path: &str| ino(&shown, &format!("anchors/{anchor}/{path}")).expect("path");
        assert_eq!(kept("run.sh").perm, 0o550, "read only, as it's shown here");
        assert_eq!((kept("a").perm, kept("a").mtime), (0o440, then));
        assert_eq!((kept("big").perm, kept("big").mtime), (0o444, then));
        assert_eq!(kept("dir/b").perm, 0o444);
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"first"), ("big", &vec![3u8; 3_000_000]), ("dir/b", b"bee"), ("dir/deep/c", b"sea"), ("run.sh", b"#!/bin/sh")]));
    }

    #[test]
    fn writing_to_an_anchor_sets_it() {
        let scratch = Scratch::new("mount-write");
        let (soup, anchor, repo) = writable(&scratch);
        let at = |path: &str| ino(&soup, &format!("anchors/{anchor}/{path}"));
        let top = at("").expect("anchor").ino.0;
        let big = vec![3u8; 3_000_000];

        // Rewriting part of a file copies it to write, then reads what's written
        let a = at("a").expect("a");
        assert_eq!(a.perm, 0o644);
        let fh = soup.open(a.ino.0, true, false).expect("open");
        soup.write(fh, 0, b"F").expect("write");
        assert_eq!(soup.read_handle(fh, 0, 100).expect("handle").expect("read"), b"First");
        soup.release(fh);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/a")), b"First");
        soup.commit();
        let first = expect_tree(&scratch, &[("a", b"First"), ("big", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea")]);
        assert_eq!(content(&repo, &anchor), first);

        // An editor's save: a new file written, renamed over the old one
        let (_, fh) = soup.create(top, OsStr::new(".a.swp")).expect("create");
        soup.write(fh, 0, b"second").expect("write");
        soup.release(fh);
        let swp = at(".a.swp").expect("swp").ino.0;
        soup.rename(top, OsStr::new(".a.swp"), top, OsStr::new("a"), false).expect("rename");
        // The kernel keeps the renamed file's inode, so it's the file's new path
        assert_eq!(soup.read(swp, 0, 100).expect("read"), b"second");
        // A directory made, one removed, and one moved, copying nothing
        let dir = at("dir").expect("dir").ino.0;
        soup.mkdir(top, OsStr::new("new")).expect("mkdir");
        soup.symlink(at("new").expect("new").ino.0, OsStr::new("link"), Path::new("../a")).expect("symlink");
        soup.unlink(dir, OsStr::new("b")).expect("unlink");
        assert_eq!(soup.rmdir(dir, OsStr::new("deep")).err(), Some(Errno::ENOTEMPTY));
        let deep_c = at("dir/deep/c").expect("c").ino.0;
        soup.rename(dir, OsStr::new("deep"), top, OsStr::new("moved"), false).expect("rename");
        assert_eq!(soup.read(deep_c, 0, 100).expect("read"), b"sea", "and what's under a renamed directory");
        assert_eq!(soup.rmdir(top, OsStr::new("dir")).err(), None, "empty now");
        // Truncating, without opening
        soup.truncate(at("big").expect("big").ino.0, None, 10).expect("truncate");
        assert!(!scratch.path().join("repo/work").join(anchor.to_string()).join("moved").exists(), "moved by marks alone");

        assert_eq!(names(&soup, &format!("anchors/{anchor}")), ["a", "big", "moved", "new"]);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/moved/c")), b"sea");
        assert_eq!(at("big").expect("big").size, 10);
        soup.commit();
        let with_link = value(&repo, &anchor);
        // expect_tree writes no symlinks, so compare once it's gone too
        soup.unlink(at("new").expect("new").ino.0, OsStr::new("link")).expect("unlink");
        soup.rmdir(top, OsStr::new("new")).expect("rmdir");
        soup.commit();
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"second"), ("big", &big[..10]), ("moved/c", b"sea")]));
        assert_ne!(with_link, value(&repo, &anchor));

        // Anchors, but not what's under cid/, are writable
        let root = value(&repo, &anchor);
        let by_cid = ino(&soup, &format!("cid/{root}/a")).expect("a");
        assert_eq!(soup.open(by_cid.ino.0, true, false).err(), Some(Errno::EROFS));
        assert_eq!(by_cid.perm, 0o444);
    }

    #[test]
    fn a_hard_link_is_a_second_name_for_what_a_file_is_now() {
        let scratch = Scratch::new("mount-link");
        let (soup, anchor, repo) = writable(&scratch);
        let at = |path: &str| ino(&soup, &format!("anchors/{anchor}/{path}"));
        let (top, dir) = (at("").expect("anchor").ino.0, at("dir").expect("dir").ino.0);
        let work = scratch.path().join("repo/work").join(anchor.to_string());
        let big = vec![3u8; 3_000_000];

        // What the anchor had is named again by its block, copying nothing
        soup.hard_link(at("dir/b").expect("b").ino.0, top, OsStr::new("b")).expect("link");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/b")), b"bee");
        assert!(!work.join("b").exists(), "linked by a mark alone");
        // What's being written is copied, and goes its own way after
        let (_, fh) = soup.create(top, OsStr::new("new")).expect("create");
        soup.write(fh, 0, b"new").expect("write");
        soup.release(fh);
        let linked = soup.hard_link(at("new").expect("new").ino.0, dir, OsStr::new("new")).expect("link");
        assert_eq!(linked.nlink, 1, "each name counts one link");
        let fh = soup.open(linked.ino.0, true, false).expect("open");
        soup.write(fh, 0, b"N").expect("write");
        soup.release(fh);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/new")), b"new", "untouched by a write to the other name");
        // A file still being copied from what the anchor had is copied whole
        let fh = soup.open(at("big").expect("big").ino.0, true, false).expect("open");
        soup.write(fh, 0, b"B").expect("write");
        soup.release(fh);
        soup.hard_link(at("big").expect("big").ino.0, dir, OsStr::new("big")).expect("link");
        let mut changed = big;
        changed.splice(..1, *b"B");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/dir/big")), changed);
        // A symlink is linked as a symlink
        soup.symlink(top, OsStr::new("to-a"), Path::new("a")).expect("symlink");
        soup.hard_link(at("to-a").expect("to-a").ino.0, dir, OsStr::new("to-a")).expect("link");
        assert_eq!(std::fs::read_link(work.join("dir/to-a")).expect("link"), Path::new("a"));
        soup.unlink(top, OsStr::new("to-a")).expect("unlink");
        soup.unlink(dir, OsStr::new("to-a")).expect("unlink");

        assert_eq!(soup.hard_link(dir, top, OsStr::new("dir2")).err(), Some(Errno::EPERM), "directories aren't linked");
        assert_eq!(soup.hard_link(at("a").expect("a").ino.0, top, OsStr::new("b")).err(), Some(Errno::EEXIST));
        // A file under cid/ is a block, named again as one, copying nothing;
        // not a directory there either
        let root = value(&repo, &anchor);
        soup.hard_link(ino(&soup, &format!("cid/{root}/a")).expect("by cid").ino.0, dir, OsStr::new("from-cid")).expect("link");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/dir/from-cid")), b"first");
        assert!(!work.join("dir/from-cid").exists(), "linked by a mark alone");
        assert_eq!(soup.hard_link(ino(&soup, &format!("cid/{root}/dir")).expect("by cid").ino.0, top, OsStr::new("dir3")).err(), Some(Errno::EPERM));
        soup.commit();
        assert_eq!(
            content(&repo, &anchor),
            expect_tree(&scratch, &[("a", b"first"), ("b", b"bee"), ("big", &changed), ("dir/b", b"bee"), ("dir/big", &changed), ("dir/deep/c", b"sea"), ("dir/from-cid", b"first"), ("dir/new", b"New"), ("new", b"new")]),
        );
    }

    #[test]
    fn an_anchor_thats_nothing_yet_is_an_empty_directory_to_fill() {
        let scratch = Scratch::new("mount-blank");
        let (soup, _, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let blank = Catalog::open_repo(&repo).expect("catalog").new_anchor().expect("anchor");
        let by_anchors = format!("anchors/{blank}");
        assert_eq!(ino(&soup, &by_anchors).expect("anchor").kind, FileType::Directory);
        assert!(names(&soup, &by_anchors).is_empty());
        assert_eq!(ino(&soup, &format!("{by_anchors}/nothing")).err(), Some(Errno::ENOENT));

        // A link made to it mounts it, as `hk anchor new` and `ln -s` would
        soup.symlink(ROOT, OsStr::new("School"), Path::new(&format!("/anchors/{blank}"))).expect("symlink");
        let school = ino(&soup, "School").expect("mounted");
        assert_eq!(school.kind, FileType::Directory);
        assert!(names(&soup, "School").is_empty());
        let (_, fh) = soup.create(school.ino.0, OsStr::new("term.md")).expect("create");
        soup.write(fh, 0, b"fall").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(content(&repo, &blank), expect_tree(&scratch, &[("term.md", b"fall")]));
        assert_eq!(read(&soup, &format!("{by_anchors}/term.md")), b"fall");
    }

    #[test]
    fn the_top_is_the_root_anchor_naming_anchors() {
        let scratch = Scratch::new("mount-root");
        let (soup, anchor, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let root = Catalog::open_repo(&repo).expect("catalog").root_anchor().expect("root").expect("root");
        assert_eq!(names(&soup, ""), ["cid", "anchors", "tags", "machines"], "naming nothing yet");
        assert_eq!(ino(&soup, "").expect("top").perm, 0o755);

        // A directory made at the top is a new anchor, mounted where it's
        // named, by a link to it
        let dir = soup.mkdir(ROOT, OsStr::new("wiki")).expect("mkdir");
        assert_eq!(dir.kind, FileType::Directory, "a directory, as mkdir must make");
        let wiki = ino(&soup, "wiki").expect("wiki");
        assert_eq!((wiki.kind, wiki.ino), (FileType::Directory, dir.ino), "what mkdir made");
        let link = soup.resolve_kept(ROOT, OsStr::new("wiki")).expect("link");
        assert_eq!(link.kind, FileType::Symlink, "kept as a link");
        let target = String::from_utf8(soup.link(link.ino.0).expect("readlink")).expect("utf-8");
        let made: Link = target.strip_prefix("/mnt/soup/anchors/").expect("to an anchor in the mount").parse().expect("anchor");
        assert!(crate::claim::is_anchor(&made));
        assert_eq!(link.size, u64::try_from(target.len()).expect("len"), "as long as it's shown");
        assert_ne!(ino(&soup, &format!("anchors/{made}")).expect("anchor").ino, wiki.ino, "a directory of its own in each place");
        assert_eq!(names(&soup, ""), ["cid", "anchors", "tags", "machines", "wiki"]);
        assert!(names(&soup, "wiki").is_empty(), "an empty directory");
        for taken in ["wiki", "cid"] {
            assert_eq!(soup.mkdir(ROOT, OsStr::new(taken)).err(), Some(Errno::EEXIST), "{taken}");
        }

        // Written to as the anchor, the root unchanged by it
        let (_, fh) = soup.create(wiki.ino.0, OsStr::new("page.md")).expect("create");
        soup.write(fh, 0, b"# Data soup").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(content(&repo, &made), expect_tree(&scratch, &[("page.md", b"# Data soup")]));
        let named = value(&repo, &root);
        let fh = soup.open(ino(&soup, &format!("anchors/{made}/page.md")).expect("page").ino.0, true, false).expect("open");
        soup.write(fh, 0, b"#").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(value(&repo, &root), named, "late bound: naming the anchor, not what it is");
        assert_eq!(read(&soup, "wiki/page.md"), b"# Data soup", "the same anchor wherever it's reached");

        // The root's an anchor of its own: files, renames, links into the mount
        let (_, fh) = soup.create(ROOT, OsStr::new("notes")).expect("create");
        soup.write(fh, 0, b"todo").expect("write");
        soup.release(fh);
        soup.rename(ROOT, OsStr::new("wiki"), ROOT, OsStr::new("docs"), false).expect("rename");
        assert_eq!(ino(&soup, "docs").expect("docs").ino, wiki.ino, "where the kernel takes it to have moved");
        assert_eq!(ino(&soup, "wiki").err(), Some(Errno::ENOENT));
        soup.symlink(ROOT, OsStr::new("first"), Path::new(&format!("/mnt/soup/anchors/{anchor}/a"))).expect("symlink");
        soup.symlink(ROOT, OsStr::new("page"), Path::new("/mnt/soup/docs/page.md")).expect("symlink");
        soup.symlink(ROOT, OsStr::new("host"), Path::new("/etc/hostname")).expect("symlink");
        let made_link = soup.symlink(ROOT, OsStr::new("again"), Path::new(&format!("/mnt/soup/anchors/{anchor}"))).expect("symlink");
        assert_eq!(made_link.kind, FileType::Symlink, "a symlink, as symlink must make");
        soup.commit();
        assert_eq!(names(&soup, ""), ["cid", "anchors", "tags", "machines", ".souprules", "again", "docs", "first", "host", "notes", "page"], "a new soup's first commit starts its rules");
        assert_eq!(read(&soup, "notes"), b"todo");
        let latest = names(&soup, ".@@").len();
        assert_eq!(read(&soup, &format!(".@@/{latest}/notes")), b"todo", "the top's versions, the root anchor's");
        assert_eq!(names(&soup, "again"), ["a", "big", "dir"], "a link made to an anchor mounts it");
        // Kept as to the anchor wherever the soup's mounted next
        let elsewhere = Soup::new(Box::new(move || Catalog::open_repo(&repo)), None).at_dir(PathBuf::from("/elsewhere"));
        let first = ino(&elsewhere, "first").expect("first");
        assert_eq!(elsewhere.link(first.ino.0).expect("readlink"), format!("/elsewhere/anchors/{anchor}/a").into_bytes(), "into an anchor, a link");
        let docs = elsewhere.resolve_kept(ROOT, OsStr::new("docs")).expect("docs");
        assert_eq!(elsewhere.link(docs.ino.0).expect("readlink"), format!("/elsewhere/anchors/{made}").into_bytes());
        assert_eq!(read(&elsewhere, "docs/page.md"), b"# Data soup");
        let page = ino(&elsewhere, "page").expect("page");
        assert_eq!(elsewhere.link(page.ino.0).expect("readlink"), format!("/elsewhere/anchors/{made}/page.md").into_bytes(), "through the anchor its name was for");
        let host = ino(&elsewhere, "host").expect("host");
        assert_eq!(elsewhere.link(host.ino.0).expect("readlink"), b"/etc/hostname", "what's outside the soup as it was");

        // Removing a mount point unmounts it, the anchor as it was
        soup.rmdir(ROOT, OsStr::new("docs")).expect("rmdir");
        assert_eq!(names(&soup, ""), ["cid", "anchors", "tags", "machines", ".souprules", "again", "first", "host", "notes", "page"]);
        assert_eq!(read(&soup, &format!("anchors/{made}/page.md")), b"# Data soup");
    }

    #[test]
    fn a_file_open_to_write_moves_to_another_anchor_with_what_s_writing_it() {
        let scratch = Scratch::new("mount-move-open");
        let (soup, _, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let personal = soup.mkdir(ROOT, OsStr::new("personal")).expect("mkdir").ino.0;
        let trash = soup.mkdir(ROOT, OsStr::new("trash")).expect("mkdir").ino.0;
        let anchor = |name: &str| -> Link {
            String::from_utf8(soup.link(soup.resolve_kept(ROOT, OsStr::new(name)).expect("link").ino.0).expect("readlink")).expect("utf-8")
                .strip_prefix("/mnt/soup/anchors/").expect("to an anchor").parse().expect("anchor")
        };
        let (personal_anchor, trash_anchor) = (anchor("personal"), anchor("trash"));

        // Saved, and trashed before it's closed, as an app trashes a note
        let (_, fh) = soup.create(personal, OsStr::new("Untitled.md")).expect("create");
        soup.write(fh, 0, b"half").expect("write");
        soup.rename(personal, OsStr::new("Untitled.md"), trash, OsStr::new("Untitled.md"), false).expect("moved, open as it is");
        assert_eq!(ino(&soup, "personal/Untitled.md").err(), Some(Errno::ENOENT));
        // The writer's the other anchor's now: it waits, and this needn't
        assert!(!soup.committer.is_settled(&trash_anchor), "trash waits for what's writing");
        soup.commit();
        assert!(soup.committer.is_settled(&personal_anchor), "personal waits for nothing");

        // What's written after is the file where it's gone
        soup.write(fh, 4, b" more").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(read(&soup, "trash/Untitled.md"), b"half more");
        assert_eq!(content(&repo, &trash_anchor), expect_tree(&scratch, &[("Untitled.md", b"half more")]));
        assert_eq!(content(&repo, &personal_anchor), expect_tree(&scratch, &[]), "gone from where it was");
    }

    #[test]
    fn a_mount_point_moved_to_another_anchor_is_its_link_moving() {
        let scratch = Scratch::new("mount-move");
        let (soup, _, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let wiki = soup.mkdir(ROOT, OsStr::new("wiki")).expect("mkdir");
        let (_, fh) = soup.create(wiki.ino.0, OsStr::new("page.md")).expect("create");
        soup.write(fh, 0, b"page").expect("write");
        soup.release(fh);
        let projects = soup.mkdir(ROOT, OsStr::new("projects")).expect("mkdir").ino.0;
        soup.mkdir(projects, OsStr::new("full")).expect("mkdir");
        soup.create(ino(&soup, "projects/full").expect("full").ino.0, OsStr::new("f")).expect("create");
        soup.commit();
        let made: Link = String::from_utf8(soup.link(soup.resolve_kept(ROOT, OsStr::new("wiki")).expect("link").ino.0).expect("readlink")).expect("utf-8")
            .strip_prefix("/mnt/soup/anchors/").expect("to an anchor").parse().expect("anchor");
        let was = value(&repo, &made);

        // What would be lost, or would lose it, is refused
        assert_eq!(soup.rename(ROOT, OsStr::new("wiki"), projects, OsStr::new("full"), false).err(), Some(Errno::ENOTEMPTY));
        assert_eq!(soup.rename(ROOT, OsStr::new("wiki"), ROOT, OsStr::new("projects"), false).err(), Some(Errno::ENOTEMPTY), "nor another mount point");
        assert_eq!(soup.rename(ROOT, OsStr::new("wiki"), projects, OsStr::new("full"), true).err(), Some(Errno::EEXIST));
        assert_eq!(soup.rename(ROOT, OsStr::new("wiki"), wiki.ino.0, OsStr::new("self"), false).err(), Some(Errno::EINVAL), "into itself");

        // The link moves, and the anchor it names is as it was
        soup.mkdir(projects, OsStr::new("empty")).expect("mkdir");
        soup.rename(ROOT, OsStr::new("wiki"), projects, OsStr::new("empty"), false).expect("rename");
        assert_eq!(ino(&soup, "projects/empty").expect("moved").ino, wiki.ino, "where the kernel takes it to have moved");
        assert_eq!(ino(&soup, "wiki").err(), Some(Errno::ENOENT));
        soup.commit();
        assert_eq!(value(&repo, &made), was, "the anchor untouched");
        let elsewhere = Soup::new(Box::new(move || Catalog::open_repo(&repo)), None).at_dir(PathBuf::from("/elsewhere"));
        let moved = elsewhere.resolve_kept(ino(&elsewhere, "projects").expect("projects").ino.0, OsStr::new("empty")).expect("link");
        assert_eq!(elsewhere.link(moved.ino.0).expect("readlink"), format!("/elsewhere/anchors/{made}").into_bytes(), "kept as a link to it");
        assert_eq!(read(&elsewhere, "projects/empty/page.md"), b"page");
        assert_eq!(names(&elsewhere, ""), ["cid", "anchors", "tags", "machines", ".souprules", "projects"]);
    }

    #[test]
    fn whats_moved_or_linked_to_another_anchor_goes_by_block_or_whole() {
        let scratch = Scratch::new("mount-graft");
        let (soup, imported, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let work = scratch.path().join("repo/work");
        // An anchor as imported, only what it had, mounted beside two of the mount's own
        soup.symlink(ROOT, OsStr::new("old"), Path::new(&format!("/mnt/soup/anchors/{imported}"))).expect("symlink");
        let wiki = soup.mkdir(ROOT, OsStr::new("wiki")).expect("mkdir").ino.0;
        // Big enough to be what backs its blocks, imported in place
        let big_page = vec![7u8; 300_000];
        let (_, fh) = soup.create(wiki, OsStr::new("page.md")).expect("create");
        soup.write(fh, 0, &big_page).expect("write");
        soup.release(fh);
        soup.mkdir(wiki, OsStr::new("sub")).expect("mkdir");
        soup.symlink(ino(&soup, "wiki/sub").expect("sub").ino.0, OsStr::new("m"), Path::new(&format!("/mnt/soup/anchors/{imported}"))).expect("symlink");
        let projects = soup.mkdir(ROOT, OsStr::new("projects")).expect("mkdir").ino.0;
        // Open to write as it's committed, so it stays in the work directory
        let holding = soup.open(ino(&soup, "wiki/page.md").expect("page").ino.0, true, false).expect("open");
        soup.commit();
        soup.release(holding);
        let made: Link = String::from_utf8(soup.link(soup.resolve_kept(ROOT, OsStr::new("wiki")).expect("link").ino.0).expect("readlink")).expect("utf-8")
            .strip_prefix("/mnt/soup/anchors/").expect("to an anchor").parse().expect("anchor");
        let (was, imported_was) = (value(&repo, &made), value(&repo, &imported));
        let old = ino(&soup, "old").expect("old").ino.0;

        // What an anchor had goes by its block, copying nothing
        soup.rename(old, OsStr::new("dir"), projects, OsStr::new("dir"), false).expect("rename");
        assert_eq!(read(&soup, "projects/dir/deep/c"), b"sea");
        assert_eq!(ino(&soup, "old/dir").err(), Some(Errno::ENOENT));
        let projects_anchor = |soup: &Soup| match soup.inode(projects).expect("inode") { Inode::Path(anchor, ..) => anchor, _ => panic!("an anchor") };
        assert!(!work.join(projects_anchor(&soup).to_string()).join("dir").exists(), "by a mark alone");
        // What's in a work directory moves there, and what it was committed as stays whole
        let on_disk = |anchor: &Link| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(work.join(anchor.to_string()).join("page.md")).expect("page"));
        let page = on_disk(&made);
        soup.rename(wiki, OsStr::new("page.md"), projects, OsStr::new("page.md"), false).expect("rename");
        assert_eq!(on_disk(&projects_anchor(&soup)), page, "moved, not copied");
        // Written to before it's committed where it's gone, what it was is kept first
        let fh = soup.open(ino(&soup, "projects/page.md").expect("page").ino.0, true, false).expect("open");
        soup.write(fh, 0, b"P").expect("write");
        soup.release(fh);
        let mut changed_page = big_page.clone();
        changed_page.splice(..1, *b"P");
        // A directory with a mount point in it, the mount point a link still
        soup.rename(wiki, OsStr::new("sub"), projects, OsStr::new("sub"), false).expect("rename");
        assert_eq!(read(&soup, "projects/sub/m/a"), b"first");
        // A hard link to another anchor names what the file is now
        soup.hard_link(ino(&soup, "old/a").expect("a").ino.0, projects, OsStr::new("a")).expect("link");
        soup.commit();

        assert_eq!(content(&repo, &imported), expect_tree(&scratch, &[("a", b"first"), ("big", &vec![3u8; 3_000_000])]));
        assert!(names(&soup, "wiki").is_empty());
        assert_eq!(names(&soup, "projects"), ["a", "dir", "page.md", "sub"]);
        assert_eq!(read(&soup, "projects/page.md"), changed_page);
        assert_eq!(read(&soup, "projects/a"), b"first");
        assert_eq!(read(&soup, &format!("cid/{was}/page.md")), big_page, "the wiki's history whole");
        let link = soup.resolve_kept(ino(&soup, "projects/sub").expect("sub").ino.0, OsStr::new("m")).expect("link");
        assert_eq!(soup.link(link.ino.0).expect("readlink"), format!("/mnt/soup/anchors/{imported}").into_bytes(), "a mount point still");
        assert_ne!(value(&repo, &imported), imported_was, "only what was moved from it gone");
        assert_eq!(read(&soup, &format!("cid/{imported_was}/dir/b")), b"bee");
    }

    #[test]
    fn a_mount_point_is_a_link_where_its_anchor_is_above() {
        let scratch = Scratch::new("mount-loops");
        let (soup, anchor, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let root = Catalog::open_repo(&repo).expect("catalog").root_anchor().expect("root").expect("root");
        let wiki = soup.mkdir(ROOT, OsStr::new("wiki")).expect("mkdir").ino.0;
        let made_anchor = match soup.inode(wiki).expect("inode") {
            Inode::Path(anchor, _, _) => anchor,
            inode => panic!("{inode:?}"),
        };
        let anchor_dir = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        for (dir, name, to) in [(wiki, "up", root), (wiki, "itself", made_anchor.clone()), (wiki, "other", anchor.clone()), (anchor_dir, "back", made_anchor)] {
            soup.symlink(dir, OsStr::new(name), Path::new(&format!("/anchors/{to}"))).expect("symlink");
        }
        soup.commit();
        let kind = |path: &str| ino(&soup, path).expect(path).kind;
        assert_eq!(kind("wiki/up"), FileType::Symlink, "the root's above");
        assert_eq!(kind("wiki/itself"), FileType::Symlink, "it's itself");
        assert_eq!(kind("wiki/other"), FileType::Directory);
        assert_eq!(kind(&format!("anchors/{anchor}/back")), FileType::Directory, "nothing above anchors/");
        assert_eq!(kind("wiki/other/back"), FileType::Symlink, "wiki's above, through other");
        assert_eq!(names(&soup, "wiki/other"), ["a", "back", "big", "dir"]);
        assert_ne!(ino(&soup, "wiki/other/dir").expect("dir").ino, ino(&soup, &format!("anchors/{anchor}/dir")).expect("dir").ino);
        assert_eq!(read(&soup, "wiki/other/dir/b"), b"bee");
    }

    #[test]
    fn a_directory_reached_twice_is_two() {
        let scratch = Scratch::new("mount-twice");
        let t = scratch.path().join("t");
        for dir in ["x", "y"] {
            std::fs::create_dir_all(t.join(dir)).expect("mkdir");
            std::fs::write(t.join(dir).join("f"), "same").expect("write");
        }
        let repo = scratch.path().join("repo");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let root = AnyCid::V1(Importer::default().add_path(&t, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        drop(catalog);
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&repo)), None);
        let (x, y) = (ino(&soup, &format!("cid/{root}/x")).expect("x"), ino(&soup, &format!("cid/{root}/y")).expect("y"));
        assert_ne!(x.ino, y.ino, "one parent each, as the kernel needs");
        let listed: Vec<u64> = soup.list(ino(&soup, &format!("cid/{root}")).expect("root").ino.0).expect("list").into_iter().map(|(_, ino, _)| ino).collect();
        assert_eq!(listed, [x.ino.0, y.ino.0], "listed as looked up");
        assert_eq!(ino(&soup, &format!("cid/{root}/x/f")).expect("f").ino, ino(&soup, &format!("cid/{root}/y/f")).expect("f").ino, "a file's one, as a hard link");
    }

    /// What of a file of an anchor is still to be copied, by chunk.
    fn unfilled(repo: &Path) -> Vec<Vec<u64>> {
        Catalog::open_repo(repo).expect("catalog").partials().expect("partials").iter()
            .map(|partial| (0..partial.len.div_ceil(overlay::CHUNK)).filter(|&chunk| !partial.is_filled(chunk)).collect())
            .collect()
    }

    #[test]
    fn a_big_file_is_copied_as_its_read_and_written() {
        let scratch = Scratch::new("mount-partial");
        let (soup, anchor, repo) = writable(&scratch);
        let mut big = vec![3u8; 3_000_000];
        let file = ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        // Opened to write, nothing's copied, but it's as big as it was
        let fh = soup.open(file, true, false).expect("open");
        let work = repo.join("work").join(anchor.to_string()).join("big");
        assert_eq!(std::fs::metadata(&work).expect("work").len(), 3_000_000);
        assert_eq!(unfilled(&repo), [vec![0, 1, 2]]);
        // A write fills the chunk it's in first, and only that
        soup.write(fh, 1_500_000, b"middle").expect("write");
        big[1_500_000..1_500_006].copy_from_slice(b"middle");
        assert_eq!(unfilled(&repo), [vec![0, 2]]);
        // A read fills what it reads
        assert_eq!(soup.read_handle(fh, 2_999_990, 100).expect("handle").expect("read"), &big[2_999_990..]);
        assert_eq!(unfilled(&repo), [vec![0]]);
        // A write over a whole chunk needn't fetch it
        let chunk = usize::try_from(overlay::CHUNK).expect("chunk");
        soup.write(fh, 0, &vec![9u8; chunk]).expect("write");
        big[..chunk].fill(9);
        assert!(unfilled(&repo).is_empty(), "all filled, and forgotten");
        soup.release(fh);
        soup.commit();
        let expected = expect_tree(&scratch, &[("a", b"first"), ("big", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea")]);
        assert_eq!(content(&repo, &anchor), expected);
    }

    /// What the mount before left uncommitted is committed as the mount
    /// serves, not before it starts: as anything written is, so it waits
    /// while something's being changed, and goes in once nothing is.
    #[test]
    fn whats_left_uncommitted_is_committed_as_the_mount_serves() {
        let scratch = Scratch::new("mount-recover-serving");
        let (soup, anchor, repo) = writable(&scratch);
        let file = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        let fh = soup.open(file, true, true).expect("open");
        soup.write(fh, 0, b"left").expect("write");
        soup.release(fh);
        let was = value(&repo, &anchor);
        drop(soup);

        let opened = repo.clone();
        let again = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        let changing = again.writing();
        again.start();
        assert_eq!(read(&again, &format!("anchors/{anchor}/a")), b"left", "served already");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(value(&repo, &anchor), was, "not committed under a change");
        drop(changing);
        let started = std::time::Instant::now();
        while value(&repo, &anchor) == was && started.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        again.finish();
        let big = vec![3u8; 3_000_000];
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"left"), ("big", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea")]));
    }

    /// What's committed leaves the work directory for the soup, and is
    /// shown from there as it was; a file open to write stays till it's
    /// closed and the anchor's committed again, and what the rules skip
    /// stays for good.
    #[test]
    fn whats_committed_leaves_the_work_directory_and_is_shown_as_it_was() {
        let scratch = Scratch::new("mount-fold");
        let (soup, anchor, repo) = writable(&scratch);
        first_rules(&scratch, &repo);
        let write = |path: &str, offset: u64, data: &[u8]| {
            let fh = soup.open(ino(&soup, &format!("anchors/{anchor}/{path}")).expect("path").ino.0, true, offset == 0).expect("open");
            soup.write(fh, offset, data).expect("write");
            soup.release(fh);
        };
        write("a", 0, b"second");
        write("big", 10, b"x");
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        let (_, fh) = soup.create(top, OsStr::new("film.part")).expect("create");
        soup.write(fh, 0, b"half a film").expect("write");
        soup.release(fh);
        let held = soup.open(ino(&soup, &format!("anchors/{anchor}/dir/b")).expect("b").ino.0, true, true).expect("open");
        soup.write(held, 0, b"bees").expect("write");
        soup.fsync(held, false).expect("sync");
        let work = |rel: &str| soup.work_path(&anchor, Path::new(rel)).expect("work");
        assert!(work("a").exists() && work("big").exists() && work("dir/b").exists());

        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        let mut big = vec![3u8; 3_000_000];
        big[10] = b'x';
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"second"), ("big", &big), ("dir/b", b"bees"), ("dir/deep/c", b"sea")]));
        assert!(!work("a").exists() && !work("big").exists(), "committed, they've left");
        assert!(work("dir/b").exists(), "open to write, it stays");
        assert!(work("film.part").exists(), "skipped, it stays");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/a")), b"second");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/big")), big);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/film.part")), b"half a film");

        // Closed, and committed with what's written next
        soup.release(held);
        write("big", 11, b"y");
        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        big[11] = b'y';
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"second"), ("big", &big), ("dir/b", b"bees"), ("dir/deep/c", b"sea")]));
        assert!(!work("big").exists() && !work("dir/b").exists() && !work("dir").exists(), "all of it's left");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/big")), big);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/dir/b")), b"bees");
        assert!(work("film.part").exists(), "still skipped");
    }

    /// What a mount before left committed in the work directory is folded
    /// out as the next starts, and what's written after commits over all of
    /// it, losing none.
    #[test]
    fn whats_folded_as_a_mount_starts_is_all_there_after() {
        let scratch = Scratch::new("mount-fold-restart");
        let (soup, anchor, repo) = writable(&scratch);
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        let mut held = Vec::new();
        for name in ["one", "two", "three"] {
            let (_, fh) = soup.create(top, OsStr::new(name)).expect("create");
            soup.write(fh, 0, name.as_bytes()).expect("write");
            soup.fsync(fh, false).expect("sync");
            held.push(fh);
        }
        soup.rename(top, OsStr::new("a"), top, OsStr::new("renamed"), false).expect("rename");
        // Gone, as a mark, and made again in the work directory over it
        soup.unlink(ino(&soup, &format!("anchors/{anchor}/dir")).expect("dir").ino.0, OsStr::new("b")).expect("unlink");
        let dir = ino(&soup, &format!("anchors/{anchor}/dir")).expect("dir").ino.0;
        let (_, fh) = soup.create(dir, OsStr::new("b")).expect("create");
        soup.write(fh, 0, b"bee").expect("write");
        soup.release(fh);
        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        let (_, fh) = soup.create(dir, OsStr::new("b")).expect("create");
        soup.write(fh, 0, b"bee").expect("write");
        soup.fsync(fh, false).expect("sync");
        held.push(fh);
        // Committed with them open, so they stay, as a mount before folding left them
        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        assert!(soup.work_path(&anchor, Path::new("one")).expect("work").exists());
        for fh in held {
            soup.release(fh);
        }
        let committed = value(&repo, &anchor);
        drop(soup);

        let opened = repo.clone();
        let again = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        again.committer.recover();
        assert_eq!(value(&repo, &anchor), committed, "nothing new");
        assert!(!again.work_path(&anchor, Path::new("one")).expect("work").exists(), "folded");
        let top = ino(&again, &format!("anchors/{anchor}")).expect("top").ino.0;
        let (_, fh) = again.create(top, OsStr::new("four")).expect("create");
        again.write(fh, 0, b"four").expect("write");
        again.release(fh);
        again.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        let big = vec![3u8; 3_000_000];
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("big", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea"), ("four", b"four"), ("one", b"one"), ("renamed", b"first"), ("three", b"three"), ("two", b"two")]));
    }

    /// The history of the six wiki pages lost on 2026-12-06: each renamed
    /// from what the anchor had (`Data_Soup.md` to `Data Soup.md`), then
    /// saved over many times, in place and by renaming a new file over it,
    /// committed under a mount that didn't fold; then a mount that folds
    /// starts, another file's saved, and that's committed. Nothing's lost.
    #[test]
    fn whats_renamed_then_saved_over_survives_the_first_fold() {
        let scratch = Scratch::new("mount-fold-renamed");
        let (soup, anchor, repo) = writable(&scratch);
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        soup.committer.set_folds(false);
        let commit = |soup: &Soup| soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        // As an editor saves: a new file renamed over the old
        let save_by_rename = |soup: &Soup, name: &str, data: &[u8]| {
            let top = ino(soup, &format!("anchors/{anchor}")).expect("top").ino.0;
            let (_, fh) = soup.create(top, OsStr::new(".tmp")).expect("create");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
            soup.rename(top, OsStr::new(".tmp"), top, OsStr::new(name), false).expect("rename");
        };
        let save_in_place = |soup: &Soup, name: &str, data: &[u8]| {
            let file = ino(soup, &format!("anchors/{anchor}/{name}")).expect("file").ino.0;
            soup.truncate(file, None, 0).expect("truncate");
            let fh = soup.open(file, true, false).expect("open");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };
        soup.rename(top, OsStr::new("a"), top, OsStr::new("a b"), false).expect("rename");
        commit(&soup);
        save_in_place(&soup, "a b", b"second");
        commit(&soup);
        save_by_rename(&soup, "a b", b"third");
        commit(&soup);
        save_in_place(&soup, "a b", b"fourth");
        commit(&soup);
        // What it's saved over by renaming is marked gone beneath it, but
        // only till it's committed: what's committed is the new base, and a
        // mark left over would hide the page once its work copy went, as
        // ender's two wiki pages still marked on 2026-12-08 would have
        save_by_rename(&soup, "a b", b"fourth");
        commit(&soup);
        assert_eq!(Catalog::open_repo(&repo).expect("catalog").overlay_marks(&anchor).expect("marks"), std::collections::BTreeMap::default());
        std::fs::remove_file(soup.work_path(&anchor, Path::new("a b")).expect("work")).expect("remove");
        save_by_rename(&soup, "other", b"other");
        commit(&soup);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/a b")), b"fourth");
        drop(soup);

        let opened = repo.clone();
        let again = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        again.committer.recover();
        save_by_rename(&again, "big", &vec![3u8; 3_000_000]);
        commit(&again);
        assert_eq!(read(&again, &format!("anchors/{anchor}/a b")), b"fourth");
        let big = vec![3u8; 3_000_000];
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a b", b"fourth"), ("big", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea"), ("other", b"other")]));
    }

    /// `cp` through the mount, as the kernel's `copy_file_range` asks it:
    /// all of a file the soup has, to a new file, names its block there,
    /// reading and writing nothing; a copy of part of one is read and
    /// written; and a copy written to is copied out first, as any file the
    /// soup has is, leaving what it was copied from as it was.
    #[test]
    fn a_whole_file_copied_is_its_block_named_again() {
        let scratch = Scratch::new("mount-copy-range");
        let (soup, anchor, repo) = writable(&scratch);
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        let big = ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        let copy = |name: &str, len: u64| {
            let from = soup.open(big, false, false).expect("open");
            let (_, to) = soup.create(top, OsStr::new(name)).expect("create");
            let copied = soup.copy_range((big, from, 0), (to, 0), len).expect("copy");
            let more = soup.copy_range((big, from, copied), (to, copied), len).expect("more");
            soup.release(from);
            (to, copied, more)
        };
        let (to, copied, more) = copy("copy", u64::MAX);
        assert_eq!((copied, more), (3_000_000, 0));
        assert!(!soup.work_path(&anchor, Path::new("copy")).expect("work").exists(), "nothing written");
        assert_eq!(soup.read_handle(to, 10, 4).expect("handle").expect("read"), [3u8; 4]);
        soup.release(to);
        let (part, copied, more) = copy("part", 10);
        assert_eq!((copied, more), (10, 10));
        soup.release(part);
        assert_eq!(std::fs::metadata(soup.work_path(&anchor, Path::new("part")).expect("work")).expect("written").len(), 20);
        let (edited, ..) = copy("edited", u64::MAX);
        soup.write(edited, 0, b"x").expect("write");
        soup.release(edited);
        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));

        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let block = |name: &str| Soup::base_at(&catalog, &anchor, Path::new(name)).expect("at").expect("there").0;
        assert_eq!(block("copy"), block("big"), "the same block");
        let big = vec![3u8; 3_000_000];
        let mut changed = big.clone();
        if let Some(first) = changed.first_mut() {
            *first = b'x';
        }
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"first"), ("big", &big), ("copy", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea"), ("edited", &changed), ("part", &[3u8; 20])]));
    }

    /// A name with `@@` after it is the versions of what it names,
    /// numbered, and `-1` the one before now: of a file, gone or
    /// not, a directory, or a whole anchor; looked up, never listed, and
    /// only where no name's taken already.
    #[test]
    fn a_name_with_at_at_after_it_is_its_versions() {
        let scratch = Scratch::new("mount-versions");
        let (soup, anchor, repo) = writable(&scratch);
        let top = format!("anchors/{anchor}");
        save(&soup, &anchor, "a", b"second");
        assert_eq!(names(&soup, &format!("{top}/a@@")), ["1", "2"]);
        assert_eq!(read(&soup, &format!("{top}/a@@/-1")), b"first");
        assert_eq!(read(&soup, &format!("{top}/a@@/2")), b"second");
        assert_eq!(ino(&soup, &format!("{top}/a@@/-2")).err(), Some(Errno::ENOENT));
        assert!(!names(&soup, &top).iter().any(|name| name.contains("@@")), "never listed");
        assert_eq!(ino(&soup, &format!("{top}/a@@/-1")).expect("version").perm & 0o222, 0, "not to be written to");

        // Gone, it's still had, the last it was being the one before now
        let dir = ino(&soup, &top).expect("top").ino.0;
        soup.unlink(dir, OsStr::new("a")).expect("unlink");
        soup.commit();
        assert_eq!(ino(&soup, &format!("{top}/a")).err(), Some(Errno::ENOENT));
        assert_eq!(read(&soup, &format!("{top}/a@@/-1")), b"second");
        assert_eq!(ino(&soup, &format!("{top}/never@@")).err(), Some(Errno::ENOENT));
        assert_eq!(ino(&soup, &format!("{top}/@@")).err(), Some(Errno::ENOENT));

        // A directory's are whole trees, and an anchor's its every value
        assert_eq!(names(&soup, &format!("{top}/dir@@")), ["1"]);
        assert_eq!(read(&soup, &format!("{top}/dir@@/1/deep/c")), b"sea");
        // Shown with when it was set, as a directory block says no time
        let set = crate::fs::log(&Catalog::open_repo(&repo).expect("catalog"), &anchor, Path::new("dir")).expect("log").first().expect("set").at;
        assert_eq!(ino(&soup, &format!("{top}/dir@@/1")).expect("version").mtime, SystemTime::UNIX_EPOCH + Duration::from_secs(set));
        assert_eq!(names(&soup, &format!("{top}@@")).len(), 3);
        assert_eq!(read(&soup, &format!("{top}@@/-1/a")), b"second");
        // A directory's own, from within it, as `.@@`
        assert_eq!(names(&soup, &format!("{top}/.@@")).len(), 3);
        assert_eq!(read(&soup, &format!("{top}/.@@/-1/a")), b"second");
        assert_eq!(names(&soup, &format!("{top}/dir/.@@")), ["1"]);
        // A file's, with its own time if it says one, else when it was
        // set; changed when it was set, either way
        let sets = crate::fs::numbered(&crate::fs::log(&Catalog::open_repo(&repo).expect("catalog"), &anchor, Path::new("a")).expect("log"));
        assert_eq!(sets.len(), 2);
        for version in &sets {
            let set = SystemTime::UNIX_EPOCH + Duration::from_secs(version.at);
            let attr = ino(&soup, &format!("{top}/a@@/{}", version.name)).expect("version");
            assert_eq!(attr.ctime, set, "version {}", version.name);
            // A set's time is in whole seconds, a file's to the nanosecond
            assert!(attr.mtime < set + Duration::from_secs(1), "version {}: its own time, written before it was set", version.name);
        }
        let first = SystemTime::UNIX_EPOCH + Duration::from_secs(sets.first().expect("set").at);
        assert_eq!(ino(&soup, &format!("{top}/a@@/1")).expect("first").mtime, first, "imported saying no time");

        // A name that's taken is what it is
        save(&soup, &anchor, "x@@", b"real");
        assert_eq!(read(&soup, &format!("{top}/x@@")), b"real");
    }

    /// A file's name with `@zip` after it is what's in it as a zip, if it's
    /// one, whatever it's called; with `@`, links to the views that look
    /// likely. Neither is listed or written to, and a real name wins.
    #[test]
    fn a_name_with_at_and_a_view_after_it_is_the_file_opened_up() {
        use crate::view::zip::tests::zip;
        let scratch = Scratch::new("mount-views");
        let (soup, anchor, repo) = writable(&scratch);
        let top = format!("anchors/{anchor}");
        let inner = zip(&[("deep", b"down here", 8, 0)]);
        save(&soup, &anchor, "report.docx", &zip(&[("word/document.xml", b"<w/>", 8, 0o100_644), ("in.zip", &inner, 0, 0o100_644), ("run", b"#!", 0, 0o104_755), ("link", b"word/document.xml", 0, 0o120_777)]));
        assert_eq!(names(&soup, &format!("{top}/report.docx@zip")), ["in.zip", "link", "run", "word"]);
        assert_eq!(read(&soup, &format!("{top}/report.docx@zip/word/document.xml")), b"<w/>");
        assert_eq!(read(&soup, &format!("{top}/report.docx@zip/in.zip@zip/deep")), b"down here");
        assert_eq!(ino(&soup, &format!("{top}/report.docx@zip/run")).expect("run").perm, 0o555, "nothing to write, or run as another");
        let link = ino(&soup, &format!("{top}/report.docx@zip/link")).expect("link");
        assert_eq!((link.kind, soup.link(link.ino.0).expect("readlink")), (FileType::Symlink, b"word/document.xml".to_vec()));

        // What's suggested, for it and for a zip in it, leads to it
        assert_eq!(names(&soup, &format!("{top}/report.docx@")), ["zip"]);
        let zip_link = ino(&soup, &format!("{top}/report.docx@/zip")).expect("link");
        assert_eq!(soup.link(zip_link.ino.0).expect("readlink"), b"../report.docx@zip");
        assert_eq!(names(&soup, &format!("{top}/report.docx@zip/in.zip@")), ["zip"]);
        assert!(names(&soup, &format!("{top}/a@")).is_empty(), "nothing for text");

        // Each is in what it's reached through
        let parent = |path: &str| {
            let at = ino(&soup, &format!("{top}/{path}")).expect("path").ino.0;
            soup.inodes().parent(at)
        };
        let at = |path: &str| ino(&soup, &format!("{top}/{path}")).expect("path").ino.0;
        assert_eq!(parent("report.docx@zip"), at(""));
        assert_eq!(parent("report.docx@zip/word"), at("report.docx@zip"));
        assert_eq!(parent("report.docx@zip/word/document.xml"), at("report.docx@zip/word"));
        assert_eq!(parent("report.docx@zip/in.zip@zip"), at("report.docx@zip"));

        // Nowhere else, never listed, and by a CID or its short name too
        for nothing in ["a@zip", "a@tar", "report.docx@tar", "dir@zip", "dir@", "never@zip", "never@", "@zip", "@", "report.docx@@zip", "report.docx@zip/never"] {
            assert_eq!(ino(&soup, &format!("{top}/{nothing}")).err(), Some(Errno::ENOENT), "{nothing}");
        }
        assert!(!names(&soup, &top).iter().any(|name| name.contains('@')), "never listed");
        let block = Soup::base_at(&Catalog::open_repo(&repo).expect("catalog"), &anchor, Path::new("report.docx")).expect("at").expect("there").0;
        assert_eq!(names(&soup, &format!("cid/{block}@zip/word")), ["document.xml"]);
        assert_eq!(names(&soup, &format!("cid/{}@zip/word", crate::store::short::Short(&block))), ["document.xml"]);

        // It can't be written to, and a real name is that file
        let run = ino(&soup, &format!("{top}/report.docx@zip/run")).expect("run").ino.0;
        assert!(soup.open(run, true, false).is_err());
        let view = ino(&soup, &format!("{top}/report.docx@zip")).expect("view").ino.0;
        assert!(soup.create(view, OsStr::new("new")).is_err());
        for name in ["first.last@gmail.com", "icon@2x.png", "x@zip", "a@"] {
            save(&soup, &anchor, name, b"real");
            assert_eq!(read(&soup, &format!("{top}/{name}")), b"real");
        }

        // One replaced is opened as it is now
        save(&soup, &anchor, "report.docx", &zip(&[("other", b"", 0, 0)]));
        assert_eq!(names(&soup, &format!("{top}/report.docx@zip")), ["other"]);
    }

    /// A gzipped tar opens as the tar it is, or a step at a time; and gzip
    /// alone is a file, which can be linked too.
    #[test]
    fn a_tar_is_opened_through_gzip_and_gzip_is_a_file() {
        use crate::view::{Inside, gzip::tests::gzip, tar::tests::tar};
        let scratch = Scratch::new("mount-view-tar");
        let (soup, anchor, repo) = writable(&scratch);
        let top = format!("anchors/{anchor}");
        let packed = tar(&[("src/main.c", b'0', b"int main;", ""), ("src/link", b'2', b"", "main.c")]);
        save(&soup, &anchor, "src.tgz", &gzip(&packed));
        save(&soup, &anchor, "log.gz", &gzip(b"a line"));
        save(&soup, &anchor, "src.tar", &packed);
        for path in ["src.tgz@tar", "src.tgz@gzip@tar", "src.tar@tar"] {
            assert_eq!(read(&soup, &format!("{top}/{path}/src/main.c")), b"int main;", "{path}");
            assert_eq!(names(&soup, &format!("{top}/{path}/src")), ["link", "main.c"]);
        }
        let link = ino(&soup, &format!("{top}/src.tgz@tar/src/link")).expect("link");
        assert_eq!((link.kind, soup.link(link.ino.0).expect("readlink")), (FileType::Symlink, b"main.c".to_vec()));
        for (name, suggested) in [("src.tgz", vec!["tar", "gzip"]), ("log.gz", vec!["gzip"]), ("src.tar", vec!["tar"])] {
            assert_eq!(names(&soup, &format!("{top}/{name}@")).into_iter().collect::<BTreeSet<_>>(), suggested.into_iter().map(str::to_owned).collect(), "{name}");
        }
        let log = ino(&soup, &format!("{top}/log.gz@gzip")).expect("log");
        assert_eq!((log.kind, log.size, log.perm), (FileType::RegularFile, 6, 0o444));
        assert_eq!(read(&soup, &format!("{top}/log.gz@gzip")), b"a line");
        for nothing in ["log.gz@tar", "log.gz@zip", "a@gzip", "src.tar@gzip", "log.gz@gzip/x"] {
            assert!(ino(&soup, &format!("{top}/{nothing}")).is_err(), "{nothing}");
        }

        // A program's a view once it's in the soup's `views/`
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        save(&soup, &anchor, "log.bz2", &crate::view::wasm::tests::bzip2(b"a line"));
        assert!(ino(&soup, &format!("{top}/log.bz2@bz2")).is_err());
        let dir = scratch.path().join("top");
        std::fs::create_dir_all(dir.join("views")).expect("mkdir");
        std::fs::write(dir.join("views/bz2.wasm"), crate::view::wasm::tests::BZ2).expect("write");
        let value = crate::cid::AnyCid::V1(crate::import::Importer::default().add_path(&dir, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let root = catalog.root_anchor().expect("root").expect("a root");
        catalog.set_anchor(&root, &value).expect("set");
        assert_eq!(read(&soup, &format!("{top}/log.bz2@bz2")), b"a line");
        assert_eq!(names(&soup, &format!("{top}/log.bz2@")), ["bz2"]);
        save(&soup, &anchor, "src.tar.bz2", &crate::view::wasm::tests::bzip2(&packed));
        assert_eq!(names(&soup, &format!("{top}/src.tar.bz2@")).into_iter().collect::<BTreeSet<_>>(), ["bz2", "tar"].map(str::to_owned).into());
        assert_eq!(read(&soup, &format!("{top}/src.tar.bz2@tar/src/main.c")), b"int main;");
        assert!(ino(&soup, &format!("{top}/log.bz2@tar")).is_err());
        let bz2 = crate::fs::view_named(&catalog, b"bz2").expect("named").expect("a view");
        crate::fs::link_view(&mut catalog, &bz2, Path::new(&format!("{top}/log.bz2")), Path::new(&format!("{top}/line"))).expect("link");
        assert_eq!(read(&soup, &format!("{top}/line")), b"a line");
        let mut link = |inside, file: &str, name: &str| crate::fs::link_view(&mut catalog, inside, Path::new(&format!("{top}/{file}")), Path::new(&format!("{top}/{name}")));
        link(&Inside::Tar, "src.tgz", "unpacked").expect("link");
        link(&Inside::Gzip, "log.gz", "log").expect("link");
        link(&Inside::Tar, "src.tar.bz2", "from-bz2").expect("link");
        assert!(link(&Inside::Tar, "log.gz", "not").is_err());
        assert_eq!(read(&soup, &format!("{top}/unpacked/src/main.c")), b"int main;");
        assert_eq!(read(&soup, &format!("{top}/log")), b"a line");
        assert_eq!(read(&soup, &format!("{top}/from-bz2/src/main.c")), b"int main;");
        let dir = ino(&soup, &top).expect("top").ino.0;
        let kinds: Vec<FileType> = soup.list(dir).expect("list").into_iter().filter(|(name, ..)| name == b"log" || name == b"unpacked").map(|(_, _, kind)| kind).collect();
        assert_eq!(kinds, [FileType::RegularFile, FileType::Directory]);
        soup.unlink(dir, OsStr::new("log")).expect("a file is removed as one");
        soup.commit();
        assert!(ino(&soup, &format!("{top}/log")).is_err());
    }

    /// A view linked by `hk view` is a directory of its own, of the contents
    /// the file had, which it keeps, so it's the same once the file's gone;
    /// or of a file anchor, of whatever that is. It's listed without what
    /// it's of being opened, and goes and moves as a mount point does.
    #[test]
    fn a_linked_view_is_the_file_opened_up_with_the_file_gone() {
        use crate::store::RefIndex as _;
        use crate::view::{Inside, zip::tests::zip};
        let scratch = Scratch::new("mount-view-links");
        let (soup, anchor, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let top = format!("anchors/{anchor}");
        let path = |name: &str| format!("{top}/{name}");
        let link = |file: &str, name: &str| {
            let mut catalog = Catalog::open_repo(&repo).expect("catalog");
            crate::fs::link_view(&mut catalog, &Inside::Zip, Path::new(&path(file)), Path::new(&path(name)))
        };
        save(&soup, &anchor, "photos.zip", &zip(&[("2019/cat", b"a cat", 8, 0o100_644)]));
        let of = link("photos.zip", "dir/photos").expect("link");
        assert!(link("photos.zip", "dir/photos").is_err(), "there already");
        assert!(link("a", "not").is_err(), "no zip");
        assert!(link("dir", "not").is_err(), "no file");
        assert!(link("photos.zip", "never/not").is_err(), "in no directory");
        assert!(link("photos.zip", "a/not").is_err(), "in a file");
        let at = |name: &str| ino(&soup, &path(name)).map(|attr| attr.ino.0);
        let dir = at("dir").expect("dir");
        let listed = || soup.list(dir).expect("list").into_iter().find(|(name, ..)| name == b"photos").map(|(_, ino, kind)| (ino, kind));
        assert_eq!(listed(), Some((at("dir/photos").expect("photos"), FileType::Directory)));
        assert_eq!(read(&soup, &path("dir/photos/2019/cat")), b"a cat");
        let photos = at("dir/photos").expect("photos");
        assert_eq!(soup.inodes().parent(photos), dir);

        // What it's of is where the link is, and held by it
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        soup.unlink(at("").expect("top"), OsStr::new("photos.zip")).expect("unlink");
        soup.commit();
        let symlink = crate::fs::find(&catalog, Path::new(&path("dir/photos"))).expect("find").at.expect("there");
        assert!(catalog.backrefs(of.multihash()).expect("backrefs").iter().any(|from| from.as_ref() == symlink.multihash()), "held by the link");
        let named = catalog.names_of([of.multihash()]).expect("names").remove(0);
        assert_eq!(named.into_iter().collect::<Vec<_>>(), [(PathBuf::from(path("dir/photos")), crate::store::names::Standing::Now)]);
        assert_eq!(read(&soup, &path("dir/photos/2019/cat")), b"a cat");

        // Nothing's written in it; it's moved and removed as a link
        assert!(soup.create(at("dir/photos").expect("photos"), OsStr::new("new")).is_err());
        let held = at("dir/photos").expect("photos");
        soup.rename(dir, OsStr::new("photos"), at("").expect("top"), OsStr::new("moved"), false).expect("rename");
        assert_eq!(at("moved"), Ok(held), "as the kernel takes it to be");
        soup.commit();
        assert_eq!(names(&soup, &path("moved")), ["2019"]);
        assert!(soup.rename(at("").expect("top"), OsStr::new("dir"), at("").expect("top"), OsStr::new("moved"), false).is_err(), "never replaced as an empty directory");
        soup.rmdir(at("").expect("top"), OsStr::new("moved")).expect("rmdir");
        soup.commit();
        assert_eq!(at("moved"), Err(Errno::ENOENT));

        // A symlink made to a view by its CID is one; by any other name, it's
        // only a symlink
        let made = soup.symlink(at("").expect("top"), OsStr::new("made"), Path::new(&format!("/mnt/soup/cid/{of}@zip"))).expect("symlink");
        assert_eq!(made.kind, FileType::Symlink, "what symlink makes");
        assert_eq!(soup.link(made.ino.0).expect("readlink"), format!("/mnt/soup/cid/{of}@zip").into_bytes());
        assert_eq!(names(&soup, &path("made")), ["2019"]);
        soup.symlink(at("").expect("top"), OsStr::new("later"), Path::new(&format!("/cid/{of}@later"))).expect("symlink");
        let later = ino(&soup, &path("later")).expect("later");
        assert_eq!((later.kind, soup.link(later.ino.0).expect("readlink")), (FileType::Symlink, format!("/mnt/soup/cid/{of}@later").into_bytes()));

        // Of a file anchor, it's of what that is, and an error if that's no zip
        save(&soup, &anchor, "live.zip", &zip(&[("one", b"1", 0, 0)]));
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let located = crate::fs::locate(&catalog, Path::new(&path("live.zip"))).expect("there");
        let live = crate::fs::promote(&mut catalog, &located).expect("promote");
        assert_eq!(link("live.zip", "live").expect("link"), live);
        assert_eq!(names(&soup, &path("live")), ["one"]);
        for (data, then) in [(zip(&[("two", b"2", 0, 0)]), Ok(1)), (b"no zip".to_vec(), Err(Errno::ENOTDIR))] {
            let block = AnyCid::V1(Importer::default().add_file(&data[..], &mut catalog).expect("import").cid);
            catalog.set_anchor(&live, &block).expect("set");
            assert_eq!(soup.list(at("live").expect("live")).map(|entries| entries.len()), then);
        }
        assert_eq!(soup.list(at("").expect("top")).expect("the rest is listed still").iter().filter(|(name, ..)| name == b"live").count(), 1);
    }

    /// A name with `@^` after it is the directories what it is, is in: a
    /// link to each, named as it is, or by the short name of its anchor or
    /// CID where it has none, told apart by a mark where names are shared;
    /// to the version of it that had it, under `@@/`, where that's older;
    /// under `cid/` where it's in no anchor. A directory through two mount
    /// points is one. A CID or anchor by its short name is a link to it in
    /// full.
    #[test]
    fn a_name_with_a_caret_after_it_is_the_directories_it_is_in() {
        let scratch = Scratch::new("mount-parents");
        let (soup, anchor, repo) = writable(&scratch);
        let top = format!("anchors/{anchor}");
        save(&soup, &anchor, "c", b"sea");
        // Twice in one directory, which is one it's in
        save(&soup, &anchor, "twice", b"sea");
        save(&soup, &anchor, "a", b"second");
        // Had once by a name that sorts before the others
        save(&soup, &anchor, "0", b"sea");
        save(&soup, &anchor, "0", b"zero");
        let alone = scratch.path().join("alone");
        std::fs::create_dir_all(&alone).expect("mkdir");
        std::fs::write(alone.join("c"), "sea").expect("write");
        // Not the same directory as `dir/deep`, which has only `c`
        std::fs::write(alone.join("d"), "dee").expect("write");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let loose = AnyCid::V1(Importer { hidden: true, ..Importer::default() }.add_path(&alone, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        catalog.keep(&loose).expect("keep");
        // In another anchor, mounted nowhere
        let elsewhere = scratch.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        std::fs::write(elsewhere.join("c"), "sea").expect("write");
        std::fs::write(elsewhere.join("e"), "eee").expect("write");
        let other = catalog.new_anchor().expect("anchor");
        let value = AnyCid::V1(Importer { hidden: true, ..Importer::default() }.add_path(&elsewhere, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        catalog.set_anchor(&other, &value).expect("set");
        drop(catalog);
        // The first mounted at the top, by a name after `anchors`
        soup.symlink(ROOT, OsStr::new("z"), Path::new(&format!("/anchors/{anchor}"))).expect("mount");
        // And in the other, as the wiki is in an old anchor besides the top
        let within = ino(&soup, &format!("anchors/{other}")).expect("other").ino.0;
        soup.symlink(within, OsStr::new("m"), Path::new(&format!("/anchors/{anchor}"))).expect("mount");
        soup.commit();

        // Those it's in now, mounted, then under `anchors/`, then where it
        // was, then in nothing anchored; from five down, and those through
        // the other mount point not again
        let links = |path: &str| -> Vec<(String, String)> {
            names(&soup, path).into_iter().map(|name| {
                let target = soup.link(ino(&soup, &format!("{path}/{name}")).expect("entry").ino.0).expect("link");
                (name, String::from_utf8(target).expect("utf-8"))
            }).collect()
        };
        let short = |cid: &Link| crate::store::short::Short(cid).to_string();
        let found = links(&format!("{top}/dir/deep/c@^"));
        let up = "../".repeat(5);
        assert_eq!(found.len(), 5, "{found:?}");
        assert_eq!(found.first().expect("first"), &("z".to_owned(), format!("{up}z")));
        assert_eq!(found.get(1).expect("second"), &("deep".to_owned(), format!("{up}z/dir/deep")));
        assert_eq!(found.get(2).expect("third"), &(short(&other), format!("{up}anchors/{other}")));
        let (name, was) = found.get(3).expect("fourth");
        assert!(name.starts_with("z~") && name.len() == 10 && was.starts_with(&format!("{up}z@@/")), "{name} {was}");
        assert_eq!(found.get(4).expect("fifth"), &(short(&loose), format!("{up}cid/{loose}")));
        for (at, (_, target)) in found.iter().enumerate() {
            let name = if at == 3 { "0" } else { "c" };
            assert_eq!(read(&soup, &format!("{}/{name}", target.trim_start_matches("../"))), b"sea", "{target}");
        }
        assert!(!names(&soup, &format!("{top}/dir/deep")).iter().any(|name| name.contains("@^")), "never listed");
        assert_eq!(links(&format!("{top}/dir/deep/.@^")), [("dir".to_owned(), format!("{up}z/dir"))], "a directory's own");
        let root = Catalog::open_repo(&repo).expect("catalog").root_anchor().expect("root").expect("a root");
        assert_eq!(links("z/.@^"), [(short(&root), "../..".to_owned())], "an anchor's value, where it's mounted, as it is now: in the top");

        // An older version's, through the version of the directory that had it
        let found = links(&format!("{top}/a@@/1@^"));
        let [(name, was)] = found.as_slice() else { panic!("{found:?}") };
        assert!(name == "z" && was.starts_with(&format!("{}z@@/", "../".repeat(4))), "{name} {was}");
        assert_eq!(read(&soup, &format!("{}/a", was.trim_start_matches("../"))), b"first");
        assert_eq!(ino(&soup, &format!("{top}/never@^")).err(), Some(Errno::ENOENT));
        assert_eq!(ino(&soup, &format!("{top}/@^")).err(), Some(Errno::ENOENT));

        // A name that's taken is what it is
        save(&soup, &anchor, "x@^", b"real");
        assert_eq!(read(&soup, &format!("{top}/x@^")), b"real");

        // Short names, to the CID or anchor in full beside them
        let pointer = |path: &str| soup.link(ino(&soup, path).expect("short").ino.0).expect("link");
        assert_eq!(pointer(&format!("cid/{}", short(&loose))), loose.to_string().into_bytes());
        assert_eq!(pointer(&format!("anchors/{}", short(&anchor))), anchor.to_string().into_bytes());
        assert_eq!(ino(&soup, &format!("anchors/{}", short(&loose))).err(), Some(Errno::ENOENT), "no anchor");
        assert_eq!(ino(&soup, "cid/aaaaaaaaaaaa").err(), Some(Errno::ENOENT));
    }

    /// A path's extended attributes say the block it is and, at an
    /// anchor's top, the anchor; its tags are `user.xdg.tags`, as Dolphin
    /// keeps them, of the anchor at its top, else of the block, and setting
    /// them tags and untags to make them so, in a writable mount only.
    #[test]
    fn a_paths_tags_are_its_xdg_tags_xattr_of_its_anchor_at_its_top() {
        let scratch = Scratch::new("mount-xattr");
        let (soup, anchor, repo) = writable(&scratch);
        let top = format!("anchors/{anchor}");
        let tags = OsStr::new("user.xdg.tags");
        let a = ino(&soup, &format!("{top}/a")).expect("a").ino.0;
        let block = crate::fs::find(&Catalog::open_repo(&repo).expect("catalog"), &Path::new("anchors").join(anchor.to_string()).join("a")).expect("a").at.expect("there");
        assert_eq!(soup.xattr(a, OsStr::new("user.hk.cid")), Ok(block.to_string().into_bytes()));
        assert_eq!(soup.xattr(a, OsStr::new("user.hk.anchor")), Err(Errno::ENODATA), "no anchor's top");
        assert_eq!(soup.xattr(a, tags), Err(Errno::ENODATA), "untagged");
        assert_eq!(soup.xattr_names(a), Ok(b"user.hk.cid\0".to_vec()));

        let tagged = |target: &Link| -> Vec<String> {
            let catalog = Catalog::open_repo(&repo).expect("catalog");
            let mut names: Vec<String> = catalog.claims().expect("claims").tags(target.multihash()).expect("tags").iter().filter_map(|tag| crate::claim::tag_name(tag).map(str::to_owned)).collect();
            names.sort();
            names
        };
        soup.set_xattr(a, tags, b"music, old").expect("tag");
        assert_eq!(tagged(&block), ["music", "old"]);
        assert_eq!(soup.xattr(a, tags), Ok(b"music,old".to_vec()));
        soup.set_xattr(a, tags, b"music,new").expect("retag");
        assert_eq!(tagged(&block), ["music", "new"], "old untagged, new tagged");
        soup.remove_xattr(a, tags).expect("untag");
        assert!(tagged(&block).is_empty());
        assert_eq!(soup.remove_xattr(a, tags), Err(Errno::ENODATA), "none left");
        assert_eq!(soup.set_xattr(a, OsStr::new("user.hk.cid"), b"x"), Err(Errno::EPERM), "only said");

        // At an anchor's top, the anchor's, which stays it through edits
        let dir = ino(&soup, &top).expect("top").ino.0;
        assert_eq!(soup.xattr(dir, OsStr::new("user.hk.anchor")), Ok(anchor.to_string().into_bytes()));
        soup.set_xattr(dir, tags, b"notes").expect("tag");
        assert_eq!(tagged(&anchor), ["notes"]);
        let value = Catalog::open_repo(&repo).expect("catalog").anchor_value(&anchor).expect("value").expect("set");
        assert!(tagged(&value).is_empty(), "not what it is now");

        // Read-only, it's only said
        let opened = repo.clone();
        let read_only = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None);
        let dir = ino(&read_only, &top).expect("top").ino.0;
        assert_eq!(read_only.xattr(dir, tags), Ok(b"notes".to_vec()));
        assert_eq!(read_only.set_xattr(dir, tags, b"more"), Err(Errno::EROFS));
    }

    /// A file removed from under a tag of `tags/` is untagged of that
    /// tag only, and stays where it is: so `rm tags/unreviewed/*` reviews
    /// them all. A query's isn't one tag to take away, and a read-only
    /// mount takes nothing away.
    #[test]
    fn removing_a_file_under_a_tag_untags_it() {
        let scratch = Scratch::new("mount-untag");
        let (soup, anchor, repo) = writable(&scratch);
        let soup = std::sync::Arc::new(soup);
        let path = format!("anchors/{anchor}/a");
        let block = crate::fs::find(&Catalog::open_repo(&repo).expect("catalog"), Path::new(&path)).expect("a").at.expect("there");
        let a = ino(&soup, &path).expect("a").ino.0;
        soup.set_xattr(a, OsStr::new("user.xdg.tags"), b"unreviewed,music").expect("tag");
        let tagged = || -> Vec<String> {
            let catalog = Catalog::open_repo(&repo).expect("catalog");
            let mut names: Vec<String> = catalog.claims().expect("claims").tags(block.multihash()).expect("tags").iter().filter_map(|tag| crate::claim::tag_name(tag).map(str::to_owned)).collect();
            names.sort();
            names
        };
        let dir = |name: &str| ino(&soup, &format!("tags/{name}")).expect("tag").ino.0;
        let opened = repo.clone();
        let read_only = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None);
        let read_only_dir = ino(&read_only, "tags/unreviewed").expect("tag").ino.0;
        assert_eq!(read_only.unlink(read_only_dir, OsStr::new("a")), Err(Errno::EROFS));
        assert_eq!(soup.unlink(dir("music,unreviewed"), OsStr::new("a")), Err(Errno::EPERM), "a query");

        // As the filesystem asks it, holding the write lock, which it
        // mustn't take again: that waited on itself forever
        let (done, untagged) = std::sync::mpsc::channel();
        let (asking, unreviewed) = (std::sync::Arc::clone(&soup), dir("unreviewed"));
        std::thread::spawn(move || {
            let _writing = asking.writing();
            done.send(asking.unlink(unreviewed, OsStr::new("a"))).expect("send");
        });
        untagged.recv_timeout(std::time::Duration::from_secs(10)).expect("not waiting on itself").expect("untag");
        assert_eq!(tagged(), ["music"], "only that tag");
        assert!(ino(&soup, &path).is_ok(), "still where it was");
        assert!(ino(&soup, "tags/unreviewed/a").is_err(), "gone from the tag");
        assert_eq!(soup.unlink(dir("music"), OsStr::new("b")), Err(Errno::ENOENT), "nothing so named");
    }

    /// Any other extended attribute is said of the contents: of each file
    /// with them, whatever mtime each was saved with, and of what's saved
    /// over one.
    #[test]
    fn extended_attributes_are_said_of_a_files_contents() {
        let scratch = Scratch::new("mount-said");
        let (soup, anchor, repo) = writable(&scratch);
        let note = OsStr::new("user.xdg.comment");
        let at = |name: &str| ino(&soup, &format!("anchors/{anchor}/{name}")).expect("there").ino.0;
        save(&soup, &anchor, "art", b"some kind of love");
        save(&soup, &anchor, "copy", b"some kind of love");
        let cid = |name: &str| soup.xattr(at(name), OsStr::new("user.hk.cid")).expect("cid");
        assert_ne!(cid("art"), cid("copy"), "each with its own mtime");
        assert_eq!(soup.xattr(at("art"), note), Err(Errno::ENODATA));
        soup.set_xattr(at("art"), note, b"a webtoon").expect("said");
        soup.set_xattr(at("art"), OsStr::new("user.any"), &[0, 255]).expect("said");
        for name in ["art", "copy"] {
            assert_eq!(soup.xattr(at(name), note), Ok(b"a webtoon".to_vec()), "{name}");
        }
        assert_eq!(soup.xattr_names(at("copy")), Ok(b"user.hk.cid\0user.any\0user.xdg.comment\0".to_vec()));
        // Its tags are as well, and what it was gives them up
        let tags = |name: &str| soup.xattr(at(name), OsStr::new("user.xdg.tags"));
        save(&soup, &anchor, "page", b"first");
        soup.set_xattr(at("page"), OsStr::new("user.xdg.tags"), b"said").expect("tagged");
        for data in [b"second".as_slice(), b"a third"] {
            save(&soup, &anchor, "page", data);
            assert!(tags("page").is_ok_and(|tags| tags.split(|&byte| byte == b',').any(|tag| tag == b"said")));
            assert_eq!(names(&soup, "tags/said").len(), 1, "once, not for each save");
        }
        save(&soup, &anchor, "art", b"some other kind");
        assert_eq!(soup.xattr(at("art"), note), Ok(b"a webtoon".to_vec()), "saved over");
        assert_eq!(soup.xattr(at("art"), OsStr::new("user.any")), Ok(vec![0, 255]));
        // Said of one now, it's of that alone
        soup.set_xattr(at("art"), note, b"another").expect("said");
        assert_eq!(soup.xattr(at("copy"), note), Ok(b"a webtoon".to_vec()));
        soup.remove_xattr(at("art"), note).expect("taken");
        assert_eq!(soup.xattr(at("art"), note), Err(Errno::ENODATA));
        assert_eq!(soup.remove_xattr(at("art"), note), Err(Errno::ENODATA));
        assert_eq!(soup.set_xattr(at("art"), OsStr::new("user.hk.mtime"), b"1"), Err(Errno::EPERM), "only worked out");
        assert_eq!(soup.set_xattr(at("art"), OsStr::new("trusted.any"), b"1"), Err(Errno::ENOTSUP));

        // At a folder's top that's an anchor, of the anchor
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        soup.set_xattr(top, note, b"all of it").expect("said");
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        assert!(catalog.attrs_of(anchor.multihash()).expect("attrs").contains_key(crate::claim::Attr::NOTE));
        drop(catalog);
        let read_only = Soup::new(Box::new(move || Catalog::open_repo(&repo)), None);
        let copy = ino(&read_only, &format!("anchors/{anchor}/copy")).expect("copy").ino.0;
        assert_eq!(read_only.xattr(copy, note), Ok(b"a webtoon".to_vec()));
        assert_eq!(read_only.set_xattr(copy, note, b"no"), Err(Errno::EROFS));
    }

    /// With folding off, as outside tests, what's committed stays in the
    /// work directory, and its `user.hk.cid` is what it was committed as,
    /// till it's written to again; a directory's, once nothing of its
    /// anchor waits to be committed.
    #[test]
    fn whats_committed_in_the_work_directory_says_its_cid() {
        let scratch = Scratch::new("mount-xattr-work");
        let (soup, anchor, repo) = writable(&scratch);
        soup.committer.set_folds(false);
        let commit = || soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        let cid = OsStr::new("user.hk.cid");
        let found = |rel: &str| crate::fs::find(&Catalog::open_repo(&repo).expect("catalog"), &Path::new("anchors").join(anchor.to_string()).join(rel)).expect("found").at.expect("there");
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        let (_, fh) = soup.create(top, OsStr::new("song")).expect("create");
        soup.write(fh, 0, b"la la").expect("write");
        soup.release(fh);
        let song = ino(&soup, &format!("anchors/{anchor}/song")).expect("song").ino.0;
        assert_eq!(soup.xattr(song, cid), Err(Errno::ENODATA), "not committed yet");
        assert_eq!(soup.xattr(top, cid), Err(Errno::ENODATA), "nor its directory");
        commit();
        assert!(soup.work_path(&anchor, Path::new("song")).expect("work").exists(), "not folded");
        assert_eq!(soup.xattr(song, cid), Ok(found("song").to_string().into_bytes()));
        assert_eq!(soup.xattr(top, cid), Ok(found("").to_string().into_bytes()));

        let fh = soup.open(song, true, false).expect("open");
        assert_eq!(soup.xattr(song, cid), Err(Errno::ENODATA), "open to write");
        assert_eq!(soup.xattr(top, cid), Err(Errno::ENODATA), "nor its directory meanwhile");
        soup.write(fh, 0, b"lo").expect("write");
        soup.release(fh);
        assert_eq!(soup.xattr(song, cid), Err(Errno::ENODATA), "changed since");
        commit();
        assert_eq!(soup.xattr(song, cid), Ok(found("song").to_string().into_bytes()));
    }

    /// With folding off, as outside tests, what's committed stays in the
    /// work directory: copied whole with `cp`, or linked with `ln`, while
    /// it's unchanged since, it's named again by the block it was committed
    /// as, and nothing's written; changed since, it's copied.
    #[test]
    fn a_committed_file_left_in_the_work_directory_is_copied_by_its_block() {
        let scratch = Scratch::new("mount-copy-in-place");
        let (soup, anchor, repo) = writable(&scratch);
        soup.committer.set_folds(false);
        let commit = || soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("top").ino.0;
        let data = vec![7u8; 1_000_000];
        let (_, fh) = soup.create(top, OsStr::new("song")).expect("create");
        soup.write(fh, 0, &data).expect("write");
        soup.release(fh);
        commit();
        assert!(soup.work_path(&anchor, Path::new("song")).expect("work").exists(), "not folded");
        let song = ino(&soup, &format!("anchors/{anchor}/song")).expect("song").ino.0;
        let from = soup.open(song, false, false).expect("open");
        let (_, to) = soup.create(top, OsStr::new("copied")).expect("create");
        assert_eq!(soup.copy_range((song, from, 0), (to, 0), u64::MAX).expect("copy"), 1_000_000);
        soup.release(to);
        soup.release(from);
        soup.hard_link(song, top, OsStr::new("linked")).expect("link");
        for name in ["copied", "linked"] {
            assert!(!soup.work_path(&anchor, Path::new(name)).expect("work").exists(), "{name}: nothing written");
        }
        commit();
        let was = Soup::base_at(&Catalog::open_repo(&repo).expect("catalog"), &anchor, Path::new("song")).expect("at").expect("there").0;
        // Changed since it was committed, it's copied
        let fh = soup.open(song, true, false).expect("open");
        soup.write(fh, 0, b"x").expect("write");
        soup.release(fh);
        soup.hard_link(song, top, OsStr::new("changed")).expect("link");
        assert!(soup.work_path(&anchor, Path::new("changed")).expect("work").exists(), "copied");
        commit();

        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let block = |name: &str| Soup::base_at(&catalog, &anchor, Path::new(name)).expect("at").expect("there").0;
        assert_eq!((block("copied"), block("linked")), (was.clone(), was));
        let mut changed = data.clone();
        if let Some(first) = changed.first_mut() {
            *first = b'x';
        }
        assert_eq!(read(&soup, &format!("anchors/{anchor}/copied")), data);
        assert_eq!(read(&soup, &format!("anchors/{anchor}/changed")), changed);
    }

    #[test]
    fn whats_left_to_copy_is_copied_when_next_mounted() {
        let scratch = Scratch::new("mount-partial-recover");
        let (soup, anchor, repo) = writable(&scratch);
        let file = ino(&soup, &format!("anchors/{anchor}/big")).expect("big").ino.0;
        let fh = soup.open(file, true, false).expect("open");
        soup.write(fh, 10, b"x").expect("write");
        soup.release(fh);
        // Gone before it committed, or copied the rest
        drop(soup);
        assert_eq!(unfilled(&repo), [vec![1, 2]]);
        let opened = repo.clone();
        let again = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        again.committer.recover();
        assert!(unfilled(&repo).is_empty());
        let mut big = vec![3u8; 3_000_000];
        big[10] = b'x';
        assert_eq!(content(&repo, &anchor), expect_tree(&scratch, &[("a", b"first"), ("big", &big), ("dir/b", b"bee"), ("dir/deep/c", b"sea")]));
    }

    /// `jobs/<name>/` shows a standing job's program, inputs and output,
    /// as the anchors and blocks they are, beside its file; only where
    /// nothing real's named so, and read-only itself.
    #[test]
    fn a_standing_jobs_folder_shows_what_it_reads_and_makes() {
        use crate::job::standing::{Given, Standing};
        let scratch = Scratch::new("mount-jobs");
        let (soup, anchor, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        // Directories made at the top are anchors: jobs/ a mount point too
        let made = |name: &str| -> Link {
            soup.mkdir(ROOT, OsStr::new(name)).expect("mkdir");
            let link = soup.resolve_kept(ROOT, OsStr::new(name)).expect("link");
            String::from_utf8(soup.link(link.ino.0).expect("readlink")).expect("utf-8").strip_prefix("/mnt/soup/anchors/").expect("an anchor").parse().expect("anchor")
        };
        made("jobs");
        let (facts, out) = (made("facts"), made("made"));
        let program = value(&repo, &anchor);
        let program = export::list(&Catalog::open_repo(&repo).expect("catalog"), &program).expect("list").into_iter().find(|entry| entry.name == b"a").expect("a").cid;
        let job = Standing {
            program: Given::Cid(program),
            args: Vec::new(),
            inputs: [("facts", Given::Cid(facts)), ("page", Given::At { anchor: anchor.clone(), path: "dir/b".to_owned() }), ("time", Given::Every(3600))]
                .into_iter().map(|(name, given)| (name.to_owned(), given)).collect(),
            each: Some(("movie".to_owned(), Given::At { anchor, path: "dir".to_owned() })),
            out: Some(out.clone()),
        };
        let (_, fh) = soup.create(ino(&soup, "jobs").expect("jobs").ino.0, OsStr::new("tag.job")).expect("create");
        soup.write(fh, 0, &job.text().expect("text")).expect("write");
        soup.release(fh);
        soup.commit();

        let sorted = |path: &str| {
            let mut names = names(&soup, path);
            names.sort();
            names
        };
        assert_eq!(sorted("jobs"), ["tag", "tag.job"]);
        assert_eq!(sorted("jobs/tag"), ["in", "out", "program"]);
        assert_eq!(read(&soup, "jobs/tag/program"), b"first", "a block as itself");
        assert_eq!(sorted("jobs/tag/in"), ["facts", "movie", "page"], "the time's no folder's");
        assert_eq!(read(&soup, "jobs/tag/in/page"), b"bee", "a path in an anchor");
        assert_eq!(sorted("jobs/tag/in/movie"), ["b", "deep"], "what it's run on each file of");
        assert!(names(&soup, "jobs/tag/in/facts").is_empty(), "an anchor that's nothing yet");
        assert_eq!(ino(&soup, "jobs/nothing").err(), Some(Errno::ENOENT));

        // What's there is the anchor itself: written to as it
        let (_, fh) = soup.create(ino(&soup, "jobs/tag/out").expect("out").ino.0, OsStr::new("seen")).expect("create");
        soup.write(fh, 0, b"by hand").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(content(&repo, &out), expect_tree(&scratch, &[("seen", b"by hand")]));
        assert_eq!(read(&soup, "made/seen"), b"by hand");
        // The folder itself isn't written to
        let folder = ino(&soup, "jobs/tag").expect("folder").ino.0;
        assert_eq!(soup.mkdir(folder, OsStr::new("more")).err(), Some(Errno::EROFS));
        assert_eq!(ino(&soup, "jobs/tag").expect("folder").perm & 0o222, 0, "read-only");

        // A real folder of the name is what's there
        soup.mkdir(ino(&soup, "jobs").expect("jobs").ino.0, OsStr::new("tag")).expect("mkdir");
        assert_eq!(sorted("jobs"), ["tag", "tag.job"]);
        assert!(names(&soup, "jobs/tag").is_empty());
    }

    /// `name@-tag/` is an anchor without what's tagged so, at any depth and
    /// through mount points under it; written to as the anchor itself; and
    /// only looked up, of an anchor's top.
    #[test]
    fn a_folder_without_a_tag_leaves_out_whats_tagged() {
        let scratch = Scratch::new("mount-without");
        let (soup, _, repo) = writable(&scratch);
        let soup = soup.at_dir(PathBuf::from("/mnt/soup"));
        let personal = soup.mkdir(ROOT, OsStr::new("personal")).expect("mkdir").ino.0;
        let humon = soup.mkdir(ROOT, OsStr::new("humon")).expect("mkdir").ino.0;
        let made = |dir: u64, name: &str, text: &[u8]| {
            let (_, fh) = soup.create(dir, OsStr::new(name)).expect("create");
            soup.write(fh, 0, text).expect("write");
            soup.release(fh);
        };
        made(humon, "world.md", b"a world");
        made(personal, "a.md", b"aye");
        made(personal, "b.md", b"bee");
        for dir in ["Formative", "keep"] {
            let dir = soup.mkdir(personal, OsStr::new(dir)).expect("mkdir").ino.0;
            made(dir, "x.md", b"ex");
            made(dir, "old.md", b"old");
        }
        let link = soup.resolve_kept(ROOT, OsStr::new("humon")).expect("link");
        let target = soup.link(link.ino.0).expect("readlink");
        soup.symlink(personal, OsStr::new("humon"), Path::new(OsStr::from_bytes(target.strip_prefix(b"/mnt/soup").expect("in the soup")))).expect("mount point");
        soup.commit();
        // A folder, a file in another, and a mount point's anchor
        let tag = |path: &str| soup.set_xattr(ino(&soup, path).expect("path").ino.0, OsStr::new(XATTR_TAGS), b"attic").expect("tagged");
        for path in ["personal/Formative", "personal/keep/old.md", "personal/humon"] {
            tag(path);
        }
        let sorted = |path: &str| {
            let mut names = names(&soup, path);
            names.sort();
            names
        };
        assert_eq!(sorted("personal"), ["Formative", "a.md", "b.md", "humon", "keep"], "all, reached as itself");
        assert_eq!(sorted("personal@-attic"), ["a.md", "b.md", "keep"]);
        assert_eq!(sorted("personal@-attic/keep"), ["x.md"], "at any depth");
        assert_eq!(ino(&soup, "personal@-attic/Formative").err(), Some(Errno::ENOENT), "not looked up either");
        assert_eq!(ino(&soup, "personal@-attic/keep/old.md").err(), Some(Errno::ENOENT));
        assert_eq!(sorted("personal@-other,-attic"), ["a.md", "b.md", "keep"], "several left out");
        assert_eq!(sorted("personal@-other"), ["Formative", "a.md", "b.md", "humon", "keep"]);
        assert!(!names(&soup, "").iter().any(|name| name.contains('@')), "never listed");
        // Only an anchor's top
        assert_eq!(ino(&soup, "personal/keep@-attic").err(), Some(Errno::ENOENT));
        assert_eq!(ino(&soup, "nothing@-attic").err(), Some(Errno::ENOENT));

        // The anchor itself, written to as it is, through the mount points
        // under it too, which leave out the same
        made(ino(&soup, "personal@-attic/keep").expect("keep").ino.0, "new.md", b"new");
        soup.commit();
        assert_eq!(read(&soup, "personal/keep/new.md"), b"new");
        let games = soup.mkdir(ROOT, OsStr::new("games")).expect("mkdir").ino.0;
        made(games, "played.txt", b"done");
        made(games, "next.txt", b"soon");
        let link = soup.resolve_kept(ROOT, OsStr::new("games")).expect("link");
        let target = soup.link(link.ino.0).expect("readlink");
        soup.symlink(personal, OsStr::new("games"), Path::new(OsStr::from_bytes(target.strip_prefix(b"/mnt/soup").expect("in the soup")))).expect("mount point");
        soup.commit();
        tag("games/played.txt");
        assert_eq!(sorted("personal@-attic/games"), ["next.txt"], "through a mount point under it");
        assert_eq!(sorted("personal/games"), ["next.txt", "played.txt"]);
        made(ino(&soup, "personal@-attic/games").expect("games").ino.0, "more.txt", b"more");
        soup.commit();
        let games: Link = std::str::from_utf8(&target).expect("utf-8").strip_prefix("/mnt/soup/anchors/").expect("an anchor").parse().expect("anchor");
        assert_eq!(content(&repo, &games), expect_tree(&scratch, &[("more.txt", b"more"), ("next.txt", b"soon"), ("played.txt", b"done")]));
    }

    #[test]
    fn a_hard_link_to_a_file_anchor_is_the_anchor_in_both_places() {
        let scratch = Scratch::new("mount-link-anchor");
        let (soup, anchor, repo) = writable(&scratch);
        std::fs::write(scratch.path().join("abc.txt"), "before").expect("write");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let file = AnyCid::V1(Importer::default().add_path(&scratch.path().join("abc.txt"), &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let file_anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&file_anchor, &file).expect("set");
        drop(catalog);
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        let at = ino(&soup, &format!("anchors/{file_anchor}")).expect("file anchor");

        let linked = soup.hard_link(at.ino.0, top, OsStr::new("abc.txt")).expect("link");
        assert_eq!(linked.kind, FileType::RegularFile, "a file, as what's linked is");
        let kept = soup.resolve_kept(top, OsStr::new("abc.txt")).expect("kept");
        assert_eq!(soup.link(kept.ino.0).expect("readlink"), format!("/anchors/{file_anchor}").into_bytes(), "a mount point");
        // Linked again through the mount point, the anchor still
        soup.hard_link(ino(&soup, &format!("anchors/{anchor}/abc.txt")).expect("linked").ino.0, top, OsStr::new("again.txt")).expect("link");
        // What it's set to after shows in every place
        let fh = soup.open(at.ino.0, true, false).expect("open");
        soup.write(fh, 6, b" and after").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(read(&soup, &format!("anchors/{anchor}/abc.txt")), b"before and after");
        assert_eq!(read(&soup, &format!("anchors/{anchor}/again.txt")), b"before and after");
    }

    #[test]
    fn a_file_made_an_anchor_from_outside_is_written_as_the_anchor() {
        let scratch = Scratch::new("mount-promoted");
        let (soup, anchor, repo) = writable(&scratch);
        let a = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        let fh = soup.open(a, true, false).expect("open");
        soup.write(fh, 0, b"F").expect("write");
        soup.release(fh);
        soup.commit();
        // Made an anchor by `hk fs anchor`, while the kernel still has the
        // inode it looked up, of a path that's a mount point now
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let located = crate::fs::locate(&catalog, Path::new(&format!("anchors/{anchor}/a"))).expect("locate");
        let promoted = crate::fs::promote(&mut catalog, &located).expect("promote");
        drop(catalog);
        // Linked through the inode as it was, it's the anchor that's linked
        let top = ino(&soup, &format!("anchors/{anchor}")).expect("anchor").ino.0;
        assert_eq!(soup.hard_link(a, top, OsStr::new("b")).expect("link").kind, FileType::RegularFile);
        assert_eq!(soup.link(soup.resolve_kept(top, OsStr::new("b")).expect("kept").ino.0).expect("readlink"), format!("/anchors/{promoted}").into_bytes());
        let fh = soup.open(a, true, false).expect("open, as the anchor it is now");
        soup.write(fh, 0, b"B").expect("write");
        soup.release(fh);
        let fh = soup.open(a, false, false).expect("open to read");
        assert_eq!(soup.read_handle(fh, 0, 100).expect("handle").expect("read"), b"Birst");
        soup.release(fh);
        soup.commit();
        assert_eq!(content(&repo, &promoted), expect_file(b"Birst"));
        assert_eq!(read(&soup, &format!("anchors/{anchor}/a")), b"Birst", "through the mount point it is now");
    }

    #[test]
    fn whats_written_is_committed_when_asked_whatever_its_pace() {
        let scratch = Scratch::new("mount-asked");
        let (soup, anchor, repo) = writable(&scratch);
        let a = ino(&soup, &format!("anchors/{anchor}/a")).expect("a").ino.0;
        let write = |data: &[u8]| {
            let fh = soup.open(a, true, false).expect("open");
            soup.write(fh, 0, data).expect("write");
            soup.release(fh);
        };
        write(b"F");
        soup.commit();
        let first = value(&repo, &anchor);
        // Just written, so not quiet yet: not due
        write(b"G");
        soup.committer.commit(&mut Catalog::open_repo(&repo).expect("catalog"), false);
        assert_eq!(value(&repo, &anchor), first, "not due by itself");
        // Asked, it's committed now
        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        assert_ne!(value(&repo, &anchor), first);
        assert_eq!(read(&soup, &format!("cid/{}/a", value(&repo, &anchor))), b"Girst");
        // What's open and written to since it was synced isn't whole, so waits
        let fh = soup.open(a, true, false).expect("open");
        soup.write(fh, 0, b"H").expect("write");
        let second = value(&repo, &anchor);
        soup.committer.commit_whole(&mut Catalog::open_repo(&repo).expect("catalog"));
        assert_eq!(value(&repo, &anchor), second, "not whole yet");
        soup.release(fh);
    }

    #[test]
    fn a_file_anchor_is_written_and_saved_over() {
        let scratch = Scratch::new("mount-file-anchor");
        let repo = scratch.path().join("repo");
        std::fs::write(scratch.path().join("abc.txt"), "before").expect("write");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let file = AnyCid::V1(Importer::default().add_path(&scratch.path().join("abc.txt"), &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &file).expect("set");
        drop(catalog);
        let opened = repo.clone();
        let soup = Soup::new(Box::new(move || Catalog::open_repo(&opened)), None).writable(repo.join("work"));
        let anchors = ino(&soup, "anchors").expect("anchors").ino.0;
        let name = anchor.to_string();
        let at = ino(&soup, &format!("anchors/{name}")).expect("anchor");
        assert_eq!(at.kind, FileType::RegularFile);
        // Written in place
        let fh = soup.open(at.ino.0, true, false).expect("open");
        soup.write(fh, 6, b" and after").expect("write");
        soup.release(fh);
        soup.commit();
        assert_eq!(content(&repo, &anchor), expect_file(b"before and after"));
        // Saved over, as an editor does: a loose file beside it, renamed
        let (_, fh) = soup.create(anchors, OsStr::new("abc.txt~tmp")).expect("create");
        soup.write(fh, 0, b"rewritten").expect("write");
        soup.release(fh);
        assert!(names(&soup, "anchors").contains(&"abc.txt~tmp".to_owned()));
        let tmp = ino(&soup, "anchors/abc.txt~tmp").expect("tmp").ino.0;
        soup.rename(anchors, OsStr::new("abc.txt~tmp"), anchors, OsStr::new(&name), false).expect("rename");
        assert_eq!(soup.read(tmp, 0, 100).expect("read"), b"rewritten", "the kernel's inode is the anchor's now");
        assert_eq!(names(&soup, "anchors"), std::slice::from_ref(&name));
        soup.commit();
        assert_eq!(content(&repo, &anchor), expect_file(b"rewritten"));
        // Anchors themselves stay
        assert_eq!(soup.unlink(anchors, OsStr::new(&name)).err(), Some(Errno::EPERM));
        assert_eq!(soup.rename(anchors, OsStr::new(&name), anchors, OsStr::new("elsewhere"), false).err(), Some(Errno::EPERM));
    }

    fn expect_file(data: &[u8]) -> Link {
        AnyCid::V1(Importer::default().add_file(data, &mut crate::dag::NullSink).expect("import").cid)
    }

    #[test]
    fn another_accounts_blocks_arent_there() {
        let scratch = Scratch::new("mount-accounts");
        let repo = scratch.path().to_path_buf();
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let block = Block::hash(crate::cid::Cidv1Spec::default(), b"someone else's".as_slice().into());
        catalog.act_for(1, crate::keys::Key::generate().expect("key")).expect("act");
        catalog.put_block(&block, CidVersion::V1).expect("put");
        drop(catalog);
        let soup = Soup::new(
            Box::new(move || {
                let mut catalog = Catalog::open_repo(&repo)?;
                catalog.act_for(2, crate::keys::Key::generate().map_err(|e| crate::store::Error::Invalid { store: "test", reason: e.to_string() })?)?;
                Ok(catalog)
            }),
            None,
        );
        let cid = AnyCid::V1(block.cid().clone());
        assert_eq!(ino(&soup, &format!("cid/{cid}")).err(), Some(Errno::ENOENT));
    }

    /// Another user's view of an anchor, shared to read: shown as they see
    /// it, mount points in it to their views too, and not writable till
    /// they let it be, then written for them.
    #[test]
    fn another_users_view_is_shown_as_they_see_it_and_written_if_let() {
        use crate::grants::{READ, USER, WRITE};
        let scratch = Scratch::new("mount-view");
        let repo = scratch.path().join("repo");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let root = catalog.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
        let genesis = catalog.found_grants(&root).expect("found");
        let user = catalog.user().expect("user").expect("a user");
        let bob = catalog.uid().wrapping_add(1);
        let (bobs, bob_root) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
        catalog.certify(&bob_root, &bobs.id()).expect("certify");
        catalog.grant(&genesis, &[bob_root.id()], &[USER.to_owned()], &[]).expect("grant");

        // The owner's anchor, mounting another of theirs
        let importer = Importer { hidden: true, ..Importer::default() };
        let inner_tree = scratch.path().join("inner");
        std::fs::create_dir_all(&inner_tree).expect("mkdir");
        std::fs::write(inner_tree.join("deep"), "down").expect("write");
        let inner = catalog.new_anchor().expect("anchor");
        let value = AnyCid::V1(importer.add_path(&inner_tree, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        catalog.set_anchor(&inner, &value).expect("set");
        let outer_tree = scratch.path().join("outer");
        std::fs::create_dir_all(&outer_tree).expect("mkdir");
        std::fs::write(outer_tree.join("a"), "first").expect("write");
        std::os::unix::fs::symlink(format!("/anchors/{inner}"), outer_tree.join("in")).expect("symlink");
        let outer = catalog.new_anchor().expect("anchor");
        let value = AnyCid::V1(importer.add_path(&outer_tree, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        catalog.set_anchor(&outer, &value).expect("set");
        for anchor in [&outer, &inner] {
            catalog.grant_on(&genesis, anchor, &[bob_root.id()], &[READ.to_owned()], &[], &[]).expect("grant");
        }
        catalog.act_for(bob, bobs.clone()).expect("act");
        catalog.set_user(&bob_root.id()).expect("user");
        drop(catalog);

        let opened = repo.clone();
        let key = bobs.clone();
        let soup = Soup::new(Box::new(move || {
            let mut catalog = Catalog::open_repo(&opened)?;
            catalog.act_for(bob, key.clone())?;
            Ok(catalog)
        }), None).writable(repo.join("work"));
        let view = crate::claim::view(&outer, &user).expect("view");
        assert_eq!(read(&soup, &format!("anchors/{view}/a")), b"first");
        assert_eq!(read(&soup, &format!("anchors/{view}/in/deep")), b"down", "a mount point in their view is to their view");
        assert_eq!(ino(&soup, &format!("anchors/{outer}/a")).err(), Some(Errno::ENOENT), "bob's own view of it is nothing");
        let dir = ino(&soup, &format!("anchors/{view}")).expect("view").ino.0;
        assert_eq!(soup.create(dir, OsStr::new("b")).err(), Some(Errno::EROFS), "read, not write");

        let catalog = Catalog::open_repo(&repo).expect("catalog");
        catalog.grant_on(&genesis, &outer, &[bob_root.id()], &[WRITE.to_owned()], &[], &[]).expect("grant");
        drop(catalog);
        let (_, fh) = soup.create(dir, OsStr::new("b")).expect("create");
        soup.write(fh, 0, b"bob's").expect("write");
        soup.release(fh);
        let later = std::time::Instant::now() + Duration::from_hours(1);
        let mut bobs_catalog = Catalog::open_repo(&repo).expect("catalog");
        bobs_catalog.act_for(bob, bobs).expect("act");
        soup.committer.commit_as_of(&mut bobs_catalog, false, later);
        drop(bobs_catalog);
        let owners = Catalog::open_repo(&repo).expect("catalog");
        let now = owners.anchor_value(&outer).expect("value").expect("set");
        assert_eq!(read(&soup, &format!("cid/{now}/b")), b"bob's", "written for the owner, in their view");
    }
}
