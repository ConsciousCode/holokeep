//! What a job's program is given to call: WASI's first version
//! (`wasi_snapshot_preview1`), as `wasm32-wasip1` programs are built for,
//! over what the job's handed and nothing else.
//!
//! - `/in` holds its inputs, each by its name, read as they're asked for,
//!   by CID, from the catalog. None can be written, made or removed.
//! - `/out` is a directory of its own, empty to start with: what's there
//!   once it's done is what it made.
//! - What it writes out (1) and of errors (2) is kept; nothing's read in (0).
//! - No clock, network or randomness: the time is always the epoch, sleeps
//!   are over at once, and what's random is the same each time it's run as
//!   the same job. So a job run again makes the same as it did.
//!
//! Each call here works on the program's memory as bytes, so the engines
//! need only hand it over (see `calls!`). Anything amiss in that memory is
//! `FAULT`, never a panic.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;

use crate::cid::CidRef as _;
use crate::export::{self, Kind};
use crate::model::Link;
use crate::store::Catalog;

/// The module its calls are imported from.
pub const MODULE: &str = "wasi_snapshot_preview1";

/// The most a job may write out, or of errors, kept whole.
const SAID_MOST: usize = 64 << 20;

/// What a call says went wrong, as WASI numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Errno(u16);

impl Errno {
    pub fn code(self) -> u32 { u32::from(self.0) }
}

const ACCES: Errno = Errno(2);
const BADF: Errno = Errno(8);
const EXIST: Errno = Errno(20);
pub const FAULT: Errno = Errno(21);
const INVAL: Errno = Errno(28);
const IO: Errno = Errno(29);
const ISDIR: Errno = Errno(31);
/// What's in `/in` that's neither file nor directory, a link, isn't opened.
const LOOP: Errno = Errno(32);
const NOENT: Errno = Errno(44);
const NOSYS: Errno = Errno(52);
const NOTDIR: Errno = Errno(54);
const NOTEMPTY: Errno = Errno(55);
const NOTSUP: Errno = Errno(58);
const ROFS: Errno = Errno(69);
const SPIPE: Errno = Errno(70);
const NOTCAPABLE: Errno = Errno(76);

/// What a call gives back: nothing, or what went wrong.
pub type Done = Result<(), Errno>;

/// Kinds of file, as WASI numbers them.
const CHARACTER_DEVICE: u8 = 2;
const DIRECTORY: u8 = 3;
const REGULAR_FILE: u8 = 4;
const SYMBOLIC_LINK: u8 = 7;

/// `path_open`'s flags, and a file's.
const O_CREAT: u32 = 1;
const O_DIRECTORY: u32 = 2;
const O_EXCL: u32 = 4;
const O_TRUNC: u32 = 8;
const FD_APPEND: u32 = 1;
const RIGHT_READ: u64 = 1 << 1;
const RIGHT_WRITE: u64 = 1 << 6;

fn io_errno(e: &io::Error) -> Errno {
    match e.kind() {
        io::ErrorKind::NotFound => NOENT,
        io::ErrorKind::PermissionDenied => ACCES,
        io::ErrorKind::AlreadyExists => EXIST,
        io::ErrorKind::InvalidInput => INVAL,
        io::ErrorKind::NotADirectory => NOTDIR,
        io::ErrorKind::IsADirectory => ISDIR,
        io::ErrorKind::DirectoryNotEmpty => NOTEMPTY,
        _ => IO,
    }
}

/// Some of its memory.
fn slice(mem: &[u8], at: u32, len: u32) -> Result<&[u8], Errno> {
    let at = usize::try_from(at).map_err(|_| FAULT)?;
    let end = at.checked_add(usize::try_from(len).map_err(|_| FAULT)?).ok_or(FAULT)?;
    mem.get(at..end).ok_or(FAULT)
}

fn slice_mut(mem: &mut [u8], at: u32, len: usize) -> Result<&mut [u8], Errno> {
    let at = usize::try_from(at).map_err(|_| FAULT)?;
    mem.get_mut(at..at.checked_add(len).ok_or(FAULT)?).ok_or(FAULT)
}

fn put(mem: &mut [u8], at: u32, bytes: &[u8]) -> Done {
    slice_mut(mem, at, bytes.len())?.copy_from_slice(bytes);
    Ok(())
}

fn put_u32(mem: &mut [u8], at: u32, num: u32) -> Done { put(mem, at, &num.to_le_bytes()) }

fn put_u64(mem: &mut [u8], at: u32, num: u64) -> Done { put(mem, at, &num.to_le_bytes()) }

fn get_u32(mem: &[u8], at: u32) -> Result<u32, Errno> {
    Ok(u32::from_le_bytes(slice(mem, at, 4)?.try_into().map_err(|_| FAULT)?))
}

fn len32(len: usize) -> Result<u32, Errno> { u32::try_from(len).map_err(|_| FAULT) }

fn len64(len: usize) -> u64 { u64::try_from(len).unwrap_or(u64::MAX) }

/// Where each of a list of buffers is in memory, and how long.
fn buffers(mem: &[u8], at: u32, count: u32) -> Result<Vec<(u32, u32)>, Errno> {
    (0..count).map(|n| {
        let at = n.checked_mul(8).and_then(|off| at.checked_add(off)).ok_or(FAULT)?;
        Ok((get_u32(mem, at)?, get_u32(mem, at.checked_add(4).ok_or(FAULT)?)?))
    }).collect()
}

/// The bytes of a list of buffers, one after another.
fn gathered(mem: &[u8], at: u32, count: u32) -> Result<Vec<u8>, Errno> {
    let mut all = Vec::new();
    for (at, len) in buffers(mem, at, count)? {
        all.extend_from_slice(slice(mem, at, len)?);
    }
    Ok(all)
}

/// Bytes spread over a list of buffers, as far as they go: how many went.
fn scattered(mem: &mut [u8], at: u32, count: u32, mut bytes: &[u8]) -> Result<u32, Errno> {
    let mut put_in = 0usize;
    for (at, len) in buffers(mem, at, count)? {
        let (now, rest) = bytes.split_at(bytes.len().min(usize::try_from(len).map_err(|_| FAULT)?));
        put(mem, at, now)?;
        put_in = put_in.saturating_add(now.len());
        bytes = rest;
    }
    len32(put_in)
}

/// How much a list of buffers holds.
fn room(mem: &[u8], at: u32, count: u32) -> Result<usize, Errno> {
    Ok(buffers(mem, at, count)?.iter().fold(0usize, |sum, &(_, len)| sum.saturating_add(usize::try_from(len).unwrap_or(usize::MAX))))
}

/// A number for a file, the same each time: what `ino` says.
fn number(of: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// Write what's said of a file, its `filestat`: every time is the epoch.
fn filestat(mem: &mut [u8], at: u32, ino: u64, kind: u8, size: u64) -> Done {
    let mut stat = [0u8; 64];
    let mut set = |at: usize, bytes: &[u8]| stat.get_mut(at..at.saturating_add(bytes.len())).map(|place| place.copy_from_slice(bytes));
    set(8, &ino.to_le_bytes());
    set(16, &[kind]);
    set(24, &1u64.to_le_bytes());
    set(32, &size.to_le_bytes());
    put(mem, at, &stat)
}

/// A path's parts, from a directory's own: none may go above where it
/// starts, nor be from the top.
fn joined(base: &[Vec<u8>], path: &[u8]) -> Result<Vec<Vec<u8>>, Errno> {
    if path.first() == Some(&b'/') {
        return Err(NOTCAPABLE);
    }
    let mut parts = base.to_vec();
    for part in path.split(|&byte| byte == b'/') {
        match part {
            b"" | b"." => {},
            b".." => {
                parts.pop().ok_or(NOTCAPABLE)?;
            },
            _ if part.contains(&0) => return Err(INVAL),
            _ => parts.push(part.to_vec()),
        }
    }
    Ok(parts)
}

/// What's at a place in `/in`.
#[derive(Debug, Clone)]
enum In {
    /// `/in` itself, which holds the inputs.
    Top,
    At(Link),
}

/// What a number the program has stands for.
#[derive(Debug)]
enum Fd {
    Stdin,
    Stdout,
    Stderr,
    /// A directory in `/in`, by its path from there.
    InDir(Vec<Vec<u8>>),
    /// A file in `/in`, and how far it's been read.
    InFile { cid: Link, size: u64, at: u64 },
    /// A directory in `/out`, by its path from there.
    OutDir(Vec<Vec<u8>>),
    OutFile(fs::File),
}

/// One entry of a directory, as it's listed.
struct Entry {
    name: Vec<u8>,
    ino: u64,
    kind: u8,
}

/// A job's program as it's run: what it's handed, and what it's said.
pub struct Wasi {
    catalog: Catalog,
    args: Vec<Vec<u8>>,
    inputs: BTreeMap<Vec<u8>, Link>,
    /// Where `/out` is.
    out: PathBuf,
    fds: Vec<Option<Fd>>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// Whether what it says is shown as it says it, as well as kept.
    echo: bool,
    /// What's next given as random.
    random: u64,
    /// Where it asks a model, through `hk.ask`.
    asker: super::ask::Asker,
    /// What `hk.ask` last answered, for `hk.answer` to hand over.
    reply: Vec<u8>,
    /// Why a model couldn't be asked, if it couldn't: what the program
    /// made then is let go of, not kept as what it makes.
    unasked: Option<String>,
    /// Why something in `/in` couldn't be read, if it couldn't, as a block
    /// that isn't here and couldn't be fetched: that's this machine's
    /// doing, not the program's, so what it made then isn't kept either.
    unread: std::cell::RefCell<Option<String>>,
}

impl Wasi {
    /// A program, by its name and with these arguments, given these inputs
    /// in `/in` and `out` as `/out`; what it's given as random is from
    /// `seed`, and it asks models through `asker`.
    pub fn new(catalog: Catalog, args: Vec<Vec<u8>>, inputs: BTreeMap<Vec<u8>, Link>, out: PathBuf, echo: bool, seed: u64, asker: super::ask::Asker) -> Self {
        let fds = vec![Some(Fd::Stdin), Some(Fd::Stdout), Some(Fd::Stderr), Some(Fd::InDir(Vec::new())), Some(Fd::OutDir(Vec::new()))];
        Self { catalog, args, inputs, out, fds, stdout: Vec::new(), stderr: Vec::new(), echo, random: seed, asker, reply: Vec::new(), unasked: None, unread: std::cell::RefCell::default() }
    }

    /// Why a model it asked couldn't be, if one couldn't.
    pub fn unasked(&self) -> Option<&str> { self.unasked.as_deref() }

    /// Why something it was given couldn't be read, if it couldn't.
    pub fn unread(&self) -> Option<String> { self.unread.borrow().clone() }

    /// What a program's told of what it was given that couldn't be read,
    /// noting why, the first time, for `unread`.
    fn unreadable(&self, e: &io::Error) -> Errno {
        self.unread.borrow_mut().get_or_insert_with(|| e.to_string());
        IO
    }

    /// `hk.ask`: ask a model the request at `request` (see `ask`), putting
    /// the reply's length at `len_at`, for `answer` to hand over. A request
    /// that isn't one is `INVAL`; a model that can't be asked here is why
    /// the program's stopped, as nothing it makes then would be what it
    /// makes.
    pub fn ask(&mut self, mem: &mut [u8], request: u32, len: u32, len_at: u32) -> Result<Done, String> {
        let request = match slice(mem, request, len).map(super::ask::Request::parse) {
            Ok(Ok(request)) => request,
            Ok(Err(why)) => {
                self.complain(&format!("hk.ask: {why}\n"));
                return Ok(Err(INVAL));
            },
            Err(errno) => return Ok(Err(errno)),
        };
        let (cid, answer) = super::ask::ask(&self.catalog, &self.asker, &request).inspect_err(|why| self.unasked = Some(why.clone()))?;
        self.reply = super::ask::reply(&cid, &answer);
        Ok(len32(self.reply.len()).and_then(|len| put_u32(mem, len_at, len)))
    }

    /// `hk.answer`: hand over what `ask` last answered, into `len` bytes
    /// at `buf`, as many as it said it is.
    pub fn answer(&mut self, mem: &mut [u8], buf: u32, len: u32) -> Done {
        if usize::try_from(len).map_err(|_| FAULT)? < self.reply.len() {
            return Err(INVAL);
        }
        put(mem, buf, &self.reply)
    }

    /// What it wrote out, and of errors, and the catalog it read from.
    pub fn said(self) -> (Catalog, Vec<u8>, Vec<u8>) { (self.catalog, self.stdout, self.stderr) }

    /// Say something of errors, as the program might, as if it had.
    pub fn complain(&mut self, text: &str) { self.say(2, text.as_bytes()); }

    fn fd(&mut self, fd: u32) -> Result<&mut Fd, Errno> {
        self.fds.get_mut(usize::try_from(fd).map_err(|_| BADF)?).and_then(Option::as_mut).ok_or(BADF)
    }

    /// Give a file the lowest number free.
    fn place(&mut self, fd: Fd) -> Result<u32, Errno> {
        let at = self.fds.iter().position(Option::is_none).unwrap_or_else(|| {
            self.fds.push(None);
            self.fds.len().saturating_sub(1)
        });
        if let Some(slot) = self.fds.get_mut(at) {
            *slot = Some(fd);
        }
        len32(at)
    }

    fn say(&mut self, to: u8, bytes: &[u8]) {
        let kept = if to == 1 { &mut self.stdout } else { &mut self.stderr };
        kept.extend_from_slice(bytes.get(..SAID_MOST.saturating_sub(kept.len())).unwrap_or(bytes));
        if self.echo {
            let _ = if to == 1 { io::stdout().write_all(bytes) } else { io::stderr().write_all(bytes) };
        }
    }

    /// What's at a path in `/in`.
    fn find(&self, path: &[Vec<u8>]) -> Result<In, Errno> {
        let mut parts = path.iter();
        let Some(first) = parts.next() else {
            return Ok(In::Top);
        };
        let mut at = self.inputs.get(first).cloned().ok_or(NOENT)?;
        for part in parts {
            if !export::stat(&self.catalog, &at).map_err(|e| self.unreadable(&e))?.is_dir() {
                return Err(NOTDIR);
            }
            at = export::list(&self.catalog, &at).map_err(|e| self.unreadable(&e))?.into_iter().find(|entry| entry.name == *part).ok_or(NOENT)?.cid;
        }
        Ok(In::At(at))
    }

    /// What kind of thing a CID is, and how long, if it's a file.
    fn kind(&self, cid: &Link) -> Result<(u8, u64), Errno> {
        Ok(match export::stat(&self.catalog, cid).map_err(|e| self.unreadable(&e))? {
            Kind::File(size, _) => (REGULAR_FILE, size),
            Kind::Directory(_) => (DIRECTORY, 0),
            Kind::Symlink(target) => (SYMBOLIC_LINK, len64(target.len())),
        })
    }

    /// Where a path in `/out` is.
    fn real(&self, path: &[Vec<u8>]) -> PathBuf {
        path.iter().fold(self.out.clone(), |real, part| real.join(OsStr::from_bytes(part)))
    }

    /// What's in a directory, in the order it's listed in.
    fn entries(&self, fd: &Fd) -> Result<Vec<Entry>, Errno> {
        let listed: Vec<(Vec<u8>, Link)> = match fd {
            Fd::InDir(path) => match self.find(path)? {
                In::Top => self.inputs.iter().map(|(name, cid)| (name.clone(), cid.clone())).collect(),
                In::At(cid) => export::list(&self.catalog, &cid).map_err(|e| self.unreadable(&e))?.into_iter().map(|entry| (entry.name, entry.cid)).collect(),
            },
            Fd::OutDir(path) => {
                let mut entries = Vec::new();
                for entry in fs::read_dir(self.real(path)).map_err(|e| io_errno(&e))? {
                    let entry = entry.map_err(|e| io_errno(&e))?;
                    let meta = entry.metadata().map_err(|e| io_errno(&e))?;
                    let kind = if meta.is_dir() { DIRECTORY } else { REGULAR_FILE };
                    entries.push(Entry { name: entry.file_name().as_bytes().to_vec(), ino: meta.ino(), kind });
                }
                // The same order each time, whatever the disk's
                entries.sort_by(|a, b| a.name.cmp(&b.name));
                return Ok(entries);
            },
            _ => return Err(NOTDIR),
        };
        listed.into_iter().map(|(name, cid)| Ok(Entry { ino: number(&cid.to_bytes()), kind: self.kind(&cid)?.0, name })).collect()
    }
}

mod fd;
mod paths;

/// Every call there is, by name, with what it's given, each a method of
/// [`Wasi`] taking the program's memory first: `$wrap!` makes each
/// something an engine can call.
macro_rules! calls {
    ($wrap:ident) => {
        $wrap! {
            args_get(argv: u32, buf: u32);
            args_sizes_get(count: u32, size: u32);
            environ_get(environ: u32, buf: u32);
            environ_sizes_get(count: u32, size: u32);
            clock_res_get(id: u32, res: u32);
            clock_time_get(id: u32, precision: u64, time: u32);
            fd_advise(fd: u32, offset: u64, len: u64, advice: u32);
            fd_allocate(fd: u32, offset: u64, len: u64);
            fd_close(fd: u32);
            fd_datasync(fd: u32);
            fd_fdstat_get(fd: u32, stat: u32);
            fd_fdstat_set_flags(fd: u32, flags: u32);
            fd_fdstat_set_rights(fd: u32, base: u64, inheriting: u64);
            fd_filestat_get(fd: u32, stat: u32);
            fd_filestat_set_size(fd: u32, size: u64);
            fd_filestat_set_times(fd: u32, atim: u64, mtim: u64, flags: u32);
            fd_pread(fd: u32, iovs: u32, count: u32, offset: u64, read: u32);
            fd_prestat_get(fd: u32, stat: u32);
            fd_prestat_dir_name(fd: u32, path: u32, len: u32);
            fd_pwrite(fd: u32, iovs: u32, count: u32, offset: u64, written: u32);
            fd_read(fd: u32, iovs: u32, count: u32, read: u32);
            fd_readdir(fd: u32, buf: u32, len: u32, cookie: u64, used: u32);
            fd_renumber(fd: u32, to: u32);
            fd_seek(fd: u32, offset: u64, whence: u32, at: u32);
            fd_sync(fd: u32);
            fd_tell(fd: u32, at: u32);
            fd_write(fd: u32, iovs: u32, count: u32, written: u32);
            path_create_directory(fd: u32, path: u32, len: u32);
            path_filestat_get(fd: u32, flags: u32, path: u32, len: u32, stat: u32);
            path_filestat_set_times(fd: u32, flags: u32, path: u32, len: u32, atim: u64, mtim: u64, set: u32);
            path_link(fd: u32, flags: u32, path: u32, len: u32, to_fd: u32, to: u32, to_len: u32);
            path_open(fd: u32, flags: u32, path: u32, len: u32, oflags: u32, base: u64, inheriting: u64, fdflags: u32, opened: u32);
            path_readlink(fd: u32, path: u32, len: u32, buf: u32, buf_len: u32, used: u32);
            path_remove_directory(fd: u32, path: u32, len: u32);
            path_rename(fd: u32, path: u32, len: u32, to_fd: u32, to: u32, to_len: u32);
            path_symlink(path: u32, len: u32, fd: u32, to: u32, to_len: u32);
            path_unlink_file(fd: u32, path: u32, len: u32);
            poll_oneoff(subs: u32, events: u32, count: u32, done: u32);
            proc_raise(signal: u32);
            random_get(buf: u32, len: u32);
            sched_yield();
            sock_accept(fd: u32, flags: u32, accepted: u32);
            sock_recv(fd: u32, iovs: u32, count: u32, flags: u32, len: u32, out_flags: u32);
            sock_send(fd: u32, iovs: u32, count: u32, flags: u32, len: u32);
            sock_shutdown(fd: u32, how: u32);
        }
    };
}
pub(crate) use calls;

#[cfg(test)]
mod tests {
    use super::{NOTCAPABLE, joined};

    #[test]
    fn no_path_goes_above_where_it_starts_nor_from_the_top() {
        let base = [b"a".to_vec()];
        assert_eq!(joined(&base, b"b/./../c//d"), Ok(vec![b"a".to_vec(), b"c".to_vec(), b"d".to_vec()]));
        assert_eq!(joined(&base, b".."), Ok(Vec::new()));
        assert_eq!(joined(&base, b"../.."), Err(NOTCAPABLE));
        assert_eq!(joined(&[], b"/etc/passwd"), Err(NOTCAPABLE));
    }
}
