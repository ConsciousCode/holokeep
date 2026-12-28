//! The machine's shell and its tunnels, served over 9P2000.L by the node
//! itself.
//!
//! They're the `[[serve]]` services with `shell = true` and
//! `tunnel = true` (see the wiki's Servers page). Each session's far end
//! is a file: a shell's terminal, or a tunnel's connection to a port of
//! this machine's own (localhost).
//!
//! Sessions in the style of the clone files of Plan 9's `/net`:
//!
//! - `clone`: opening it starts a session, and the file opened is then
//!   that session's `ctl`;
//! - `<n>/ctl`: reading it gives the session's number. Lines written to
//!   it, of a shell, say `term <TERM>`, `size <rows> <cols>`, `pipes`
//!   (pipes in place of a terminal, for input from none), `start` or
//!   `start <command>` (a login shell, or the shell running the command,
//!   which is the rest of what's written, over as many lines as it takes),
//!   and `eof`, which ends what's sent to it; of a tunnel, `connect <port>`, and `eof`, which ends what's sent but
//!   not what's heard; and of either, `hangup`;
//! - `<n>/data`: what the far end says, read, and what's written is sent
//!   to it. A read waits up to `HOLD` for something to say, then answers
//!   `EAGAIN`, so that no relay's timeout cuts in; it ends (reads nothing)
//!   once the far end's gone and all it said is read;
//! - `<n>/status`: of a shell, `not started`, `running`, `exited <code>`
//!   or `killed <signal>`; of a tunnel, `not connected`, `connected` or
//!   `closed`.
//!
//! A session lasts while its `ctl` is open: when it's closed, as when its
//! connection ends, the shell's hung up. Each user sees only their own
//! sessions, and a connection is one user's. Everything is `QTTMP`: none
//! of it is ever kept.
//!
//! Who's asking is the attach's: `uname` their key and `n_uname` the uid
//! they act as here, which only the node or the node's own user can have
//! said, since the socket is theirs alone. Nobody gets no shell, nor
//! anyone not a user of the host; a node not running as root gives shells
//! only as its own user, since it can't become anyone else. Tunnels go
//! to the same: a connection from localhost carries what this machine
//! trusts of itself, which is a shell's to have.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::ninep::client::libc_errno::{EACCES, EBADF, EINVAL, ENOENT, ENOTDIR, EOPNOTSUPP};
use crate::ninep::{Attr, DirEntry, GETATTR_BASIC, MSIZE, NONUNAME, NOTAG, QTDIR, QTTMP, Qid, Rmsg, StatFs, Tmsg, VERSION, dirents};
use crate::runas::Passwd;

pub mod client;
pub mod pty;
#[cfg(test)]
mod tests;

/// The longest a read of a shell's data waits for something to say.
pub const HOLD: Duration = Duration::from_secs(5);
/// The most a shell may have said that's not yet read: past it, it waits.
const BUFFERED: usize = 1 << 20;
const EAGAIN: i32 = 11;
const EBUSY: i32 = 16;
const EPERM: i32 = 1;
const ECONNREFUSED: i32 = 111;
/// The longest a tunnel waits to connect.
const CONNECT: Duration = Duration::from_secs(10);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What's served: the machine's shell, or tunnels to its own ports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Shell,
    Tunnel,
}

/// The shells or tunnels served, by session.
#[derive(Debug)]
pub struct Shells {
    kind: Kind,
    passwd: Passwd,
    /// The uid this runs as: only root becomes anyone else.
    me: u32,
    hold: Duration,
    sessions: Mutex<HashMap<u32, Arc<Session>>>,
    next: AtomicU32,
}

/// Who's asking: their key, as text, and the uid they act as here.
type Who = (Vec<u8>, u32);

/// A session: whose, and its shell.
#[derive(Debug)]
struct Session {
    n: u32,
    of: Who,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    asked: pty::Asked,
    /// The far end, once started: a shell's terminal, or a tunnel's
    /// connection.
    io: Option<File>,
    pid: Option<rustix::process::Pid>,
    /// What it's said that's not yet read.
    out: VecDeque<u8>,
    /// Whether there's no more to read from the terminal.
    pumped: bool,
    status: Option<String>,
    /// How many have its `ctl` open.
    ctls: usize,
}

impl State {
    /// Whether all it'll ever say is read.
    fn ended(&self) -> bool {
        self.out.is_empty() && self.pumped && self.status.is_some()
    }
}

/// A file of the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    Root,
    Clone,
    Dir(u32),
    Ctl(u32),
    Data(u32),
    Status(u32),
}

impl Node {
    fn qid(self) -> Qid {
        let (n, kind) = match self {
            Self::Root => (0, 0),
            Self::Clone => (0, 1),
            Self::Dir(n) => (n, 2),
            Self::Ctl(n) => (n, 3),
            Self::Data(n) => (n, 4),
            Self::Status(n) => (n, 5),
        };
        let dir = matches!(self, Self::Root | Self::Dir(_));
        Qid { kind: QTTMP | if dir { QTDIR } else { 0 }, version: 0, path: u64::from(n).checked_shl(4).unwrap_or_default() | kind }
    }

    const fn session(self) -> Option<u32> {
        match self {
            Self::Root | Self::Clone => None,
            Self::Dir(n) | Self::Ctl(n) | Self::Data(n) | Self::Status(n) => Some(n),
        }
    }
}

impl Shells {
    /// Shells, or tunnels, for the host's users, as `me`.
    pub fn new(kind: Kind, passwd: Passwd, me: u32) -> Self {
        Self::holding(kind, passwd, me, HOLD)
    }

    /// As `new`, a read waiting at most `hold`.
    pub fn holding(kind: Kind, passwd: Passwd, me: u32, hold: Duration) -> Self {
        Self { kind, passwd, me, hold, sessions: Mutex::default(), next: AtomicU32::new(1) }
    }

    /// Whether a uid may have a shell here: it's a user of the host, not
    /// nobody, and this is root or them.
    fn may(&self, uid: u32) -> bool {
        uid != NONUNAME && uid != self.passwd.nobody() && self.passwd.login(uid).is_some() && (self.me == 0 || uid == self.me)
    }

    fn session(&self, n: u32) -> Option<Arc<Session>> {
        lock(&self.sessions).get(&n).cloned()
    }

    /// A new session of `who`'s.
    fn open(&self, who: &Who) -> Arc<Session> {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let session = Arc::new(Session { n, of: who.clone(), state: Mutex::default(), changed: Condvar::new() });
        lock(&session.state).ctls = 1;
        lock(&self.sessions).insert(n, Arc::clone(&session));
        session
    }

    /// Its `ctl` closed once: if by the last who had it open, the shell's
    /// hung up and the session's gone.
    fn release(&self, n: u32) {
        let Some(session) = self.session(n) else { return };
        let mut state = lock(&session.state);
        state.ctls = state.ctls.saturating_sub(1);
        if state.ctls == 0 {
            hang_up(&state);
            drop(state);
            lock(&self.sessions).remove(&n);
        }
    }

    /// Start a session's shell, as asked.
    fn start(&self, session: &Arc<Session>, command: Option<String>) -> Result<(), i32> {
        let login = self.passwd.login(session.of.1).cloned().ok_or(EACCES)?;
        let mut state = lock(&session.state);
        if state.pid.is_some() {
            return Err(EBUSY);
        }
        state.asked.command = command;
        let started = pty::start(&login, login.uid != self.me, &state.asked).map_err(|e| {
            eprintln!("shell for {}: {e}", login.name);
            e.raw_os_error().unwrap_or(crate::ninep::client::libc_errno::EIO)
        })?;
        state.pid = rustix::process::Pid::from_raw(i32::try_from(started.child.id()).unwrap_or(0));
        state.io = Some(started.io);
        state.status = None;
        drop(state);
        pump(Arc::clone(session), started.out);
        wait(Arc::clone(session), started.child);
        Ok(())
    }

    /// Connect a session's tunnel to a port of this machine's own.
    fn connect(session: &Arc<Session>, port: u16) -> Result<(), i32> {
        let mut state = lock(&session.state);
        if state.io.is_some() || state.status.is_some() {
            return Err(EBUSY);
        }
        let addrs = [std::net::SocketAddr::from(([127, 0, 0, 1], port)), std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port))];
        let mut refused = ECONNREFUSED;
        for addr in addrs {
            match std::net::TcpStream::connect_timeout(&addr, CONNECT) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    let io = File::from(std::os::fd::OwnedFd::from(stream));
                    let reader = io.try_clone().map_err(|_| crate::ninep::client::libc_errno::EIO)?;
                    state.io = Some(io);
                    drop(state);
                    pump(Arc::clone(session), reader);
                    return Ok(());
                },
                Err(e) => refused = e.raw_os_error().unwrap_or(ECONNREFUSED),
            }
        }
        Err(refused)
    }
}

/// Hang up a session: its shell, if it's still running, or its tunnel's
/// connection.
fn hang_up(state: &State) {
    match (state.pid, &state.status, &state.io) {
        (Some(pid), None, _) => {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::HUP);
        },
        (None, _, Some(io)) => {
            let _ = rustix::net::shutdown(io, rustix::net::Shutdown::Both);
        },
        _ => {},
    }
}

/// Read what a shell says into its session, till there's no more.
fn pump(session: Arc<Session>, mut pty: File) {
    let spawned = std::thread::Builder::new().name("shell-pump".into()).spawn(move || {
        let mut buf = vec![0; 1 << 16];
        loop {
            {
                let state = lock(&session.state);
                // Wait while it's said more than anyone's read
                let _unused = session.changed.wait_while(state, |state| state.out.len() >= BUFFERED && state.ctls > 0).unwrap_or_else(PoisonError::into_inner);
            }
            // A terminal no one has open anymore reads EIO
            let read = match pty.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            let mut state = lock(&session.state);
            // Hung up, what it says has no one to read it
            if state.ctls > 0 {
                state.out.extend(buf.get(..read).unwrap_or_default());
            }
            drop(state);
            session.changed.notify_all();
        }
        let mut state = lock(&session.state);
        state.pumped = true;
        // A tunnel's ended with its connection; a shell's when it exits
        if state.pid.is_none() && state.status.is_none() {
            state.status = Some("closed".into());
        }
        drop(state);
        session.changed.notify_all();
    });
    if spawned.is_err() {
        eprintln!("shell: no thread to read it");
    }
}

/// Wait for a shell to end, and say how it did.
fn wait(session: Arc<Session>, mut child: std::process::Child) {
    let spawned = std::thread::Builder::new().name("shell-wait".into()).spawn(move || {
        use std::os::unix::process::ExitStatusExt as _;
        let status = match child.wait() {
            Ok(status) => status.code().map_or_else(|| format!("killed {}", status.signal().unwrap_or(0)), |code| format!("exited {code}")),
            Err(e) => format!("lost: {e}"),
        };
        let mut state = lock(&session.state);
        state.status = Some(status);
        // Its terminal's ours alone now: what's left in it is read, then EIO
        state.io = None;
        drop(state);
        session.changed.notify_all();
    });
    if spawned.is_err() {
        eprintln!("shell: no thread to wait on it");
    }
}

/// What's written back on a connection, and the reads waiting to be.
struct Out {
    stream: UnixStream,
    /// Reads being waited on, by tag.
    waiting: HashSet<u16>,
    /// Those of them flushed, so never to be answered.
    flushed: HashSet<u16>,
}

/// A connection: who attached, and their fids.
struct Conn {
    shells: Arc<Shells>,
    who: Option<Who>,
    /// Each fid's file, and whether it's open.
    fids: HashMap<u32, (Node, bool)>,
    out: Arc<Mutex<Out>>,
}

/// Serve shells on a socket, a thread for each connection, till it can't
/// be listened on.
pub fn listen(shells: Arc<Shells>, listener: UnixListener) {
    let spawned = std::thread::Builder::new().name("shells".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let shells = Arc::clone(&shells);
            let _ = std::thread::Builder::new().name("shell-conn".into()).spawn(move || serve(shells, stream));
        }
    });
    if spawned.is_err() {
        eprintln!("shell: no thread to serve it");
    }
}

/// Listen for shells where the repo's node serves them, only to its own
/// user, as `listen` does.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, format!("a node is already serving shells on {}", path.display())));
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Answer a connection's requests till it ends, then hang up what it had
/// open.
pub fn serve(shells: Arc<Shells>, stream: UnixStream) {
    let Ok(mut reader) = stream.try_clone() else { return };
    let out = Arc::new(Mutex::new(Out { stream, waiting: HashSet::new(), flushed: HashSet::new() }));
    let mut conn = Conn { shells, who: None, fids: HashMap::new(), out };
    let mut msize = MSIZE;
    while let Ok(message) = crate::ninep::read_message(&mut reader, msize) {
        let (tag, answer) = match Tmsg::decode(&message) {
            Ok((tag, Tmsg::Version { msize: theirs, version })) => {
                msize = theirs.min(MSIZE);
                // A new version starts the connection afresh
                conn.clunk_all();
                (tag, Ok(Rmsg::Version { msize, version: if version == VERSION { VERSION.to_vec() } else { b"unknown".to_vec() } }))
            },
            Ok((tag, Tmsg::Flush { oldtag })) => {
                let mut out = lock(&conn.out);
                if out.waiting.contains(&oldtag) {
                    out.flushed.insert(oldtag);
                }
                drop(out);
                (tag, Ok(Rmsg::Flush))
            },
            Ok((tag, Tmsg::Read { fid, count, offset })) => match conn.read(tag, fid, offset, count) {
                // Answered once there's something to say
                Ok(None) => continue,
                Ok(Some(answer)) => (tag, Ok(answer)),
                Err(errno) => (tag, Err(errno)),
            },
            Ok((tag, request)) => (tag, conn.handle(request)),
            Err(_) => (message.get(5..7).and_then(|tag| tag.try_into().ok()).map_or(NOTAG, u16::from_le_bytes), Err(EOPNOTSUPP)),
        };
        if answer_on(&conn.out, tag, answer).is_err() {
            break;
        }
    }
    conn.clunk_all();
}

/// Write an answer back, unless it's been flushed.
fn answer_on(out: &Mutex<Out>, tag: u16, answer: Result<Rmsg, i32>) -> io::Result<()> {
    let answer = answer.unwrap_or_else(|errno| Rmsg::Lerror { ecode: u32::try_from(errno).unwrap_or(5) });
    let mut out = lock(out);
    out.waiting.remove(&tag);
    if out.flushed.remove(&tag) {
        return Ok(());
    }
    crate::ninep::write_message(&mut out.stream, &answer.encode(tag)?)
}

/// What can be read of a session's data now: some, or nothing at its end;
/// or none, to wait for.
fn take(state: &mut State, count: u32) -> Option<Vec<u8>> {
    if state.out.is_empty() && !state.ended() {
        return None;
    }
    let count = usize::try_from(count).unwrap_or(usize::MAX).min(state.out.len());
    Some(state.out.drain(..count).collect())
}

/// A text file's bytes from an offset.
fn text_from(text: &str, offset: u64, count: u32) -> Vec<u8> {
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let end = start.saturating_add(usize::try_from(count).unwrap_or(usize::MAX));
    text.as_bytes().get(start.min(text.len())..end.min(text.len())).unwrap_or_default().to_vec()
}

impl Conn {
    fn who(&self) -> Result<&Who, i32> {
        self.who.as_ref().ok_or(EACCES)
    }

    fn fid(&self, fid: u32) -> Result<(Node, bool), i32> {
        self.fids.get(&fid).copied().ok_or(EBADF)
    }

    /// A session of the asker's.
    fn session(&self, n: u32) -> Result<Arc<Session>, i32> {
        let who = self.who()?;
        self.shells.session(n).filter(|session| &session.of == who).ok_or(ENOENT)
    }

    /// Where a name leads from a file.
    fn walk_one(&self, from: Node, name: &[u8]) -> Result<Node, i32> {
        match (from, name) {
            (Node::Root | Node::Dir(_), b"..") => Ok(Node::Root),
            (Node::Root, b"clone") => Ok(Node::Clone),
            (Node::Root, name) => {
                let n = std::str::from_utf8(name).ok().and_then(|n| n.parse().ok()).ok_or(ENOENT)?;
                self.session(n).map(|_| Node::Dir(n))
            },
            (Node::Dir(n), b"ctl") => Ok(Node::Ctl(n)),
            (Node::Dir(n), b"data") => Ok(Node::Data(n)),
            (Node::Dir(n), b"status") => Ok(Node::Status(n)),
            (Node::Dir(_), _) => Err(ENOENT),
            _ => Err(ENOTDIR),
        }
    }

    fn handle(&mut self, request: Tmsg) -> Result<Rmsg, i32> {
        match request {
            Tmsg::Attach { fid, uname, n_uname, .. } => {
                let who = (uname, n_uname);
                // A connection's one user's
                if !self.shells.may(n_uname) || self.who.as_ref().is_some_and(|had| had != &who) {
                    return Err(EACCES);
                }
                self.who = Some(who);
                self.fids.insert(fid, (Node::Root, false));
                Ok(Rmsg::Attach { qid: Node::Root.qid() })
            },
            Tmsg::Walk { fid, newfid, names } => {
                let (mut at, _) = self.fid(fid)?;
                let mut qids = Vec::new();
                for name in &names {
                    match self.walk_one(at, name) {
                        Ok(next) => at = next,
                        Err(errno) if qids.is_empty() => return Err(errno),
                        Err(_) => return Ok(Rmsg::Walk { qids }),
                    }
                    qids.push(at.qid());
                }
                self.fids.insert(newfid, (at, false));
                Ok(Rmsg::Walk { qids })
            },
            Tmsg::Clunk { fid } => {
                self.clunk(fid);
                Ok(Rmsg::Clunk)
            },
            Tmsg::Lopen { fid, .. } => self.lopen(fid),
            Tmsg::Write { fid, data, .. } => self.write(fid, &data),
            Tmsg::Getattr { fid, .. } => self.getattr(fid),
            Tmsg::Readdir { fid, offset, count } => self.readdir(fid, offset, count),
            Tmsg::Statfs { .. } => Ok(Rmsg::Statfs(StatFs { namelen: 255, ..StatFs::default() })),
            Tmsg::Setattr { .. } | Tmsg::Lcreate { .. } | Tmsg::Mkdir { .. } | Tmsg::Symlink { .. } | Tmsg::Remove { .. } | Tmsg::Renameat { .. } | Tmsg::Unlinkat { .. } => Err(EPERM),
            Tmsg::Fsync { .. } => Ok(Rmsg::Fsync),
            _ => Err(EOPNOTSUPP),
        }
    }

    fn lopen(&mut self, fid: u32) -> Result<Rmsg, i32> {
        let (node, _) = self.fid(fid)?;
        let node = match node {
            Node::Clone => Node::Ctl(self.shells.open(self.who()?).n),
            Node::Ctl(n) => {
                let session = self.session(n)?;
                let mut state = lock(&session.state);
                state.ctls = state.ctls.saturating_add(1);
                node
            },
            _ => node,
        };
        self.fids.insert(fid, (node, true));
        Ok(Rmsg::Lopen { qid: node.qid(), iounit: 0 })
    }

    /// A read: answered now, or, of data with nothing to say yet, by a
    /// thread once there is, or at `HOLD`.
    fn read(&self, tag: u16, fid: u32, offset: u64, count: u32) -> Result<Option<Rmsg>, i32> {
        let (node, open) = self.fid(fid)?;
        if !open {
            return Err(EBADF);
        }
        let data = match node {
            Node::Ctl(n) => text_from(&format!("{n}\n"), offset, count),
            Node::Status(n) => {
                let session = self.session(n)?;
                let state = lock(&session.state);
                let status = state.status.clone().unwrap_or_else(|| {
                    match (self.shells.kind, state.pid.is_some() || state.io.is_some()) {
                        (Kind::Shell, true) => "running",
                        (Kind::Shell, false) => "not started",
                        (Kind::Tunnel, true) => "connected",
                        (Kind::Tunnel, false) => "not connected",
                    }
                    .into()
                });
                drop(state);
                text_from(&format!("{status}\n"), offset, count)
            },
            Node::Data(n) => {
                let session = self.session(n)?;
                let taken = take(&mut lock(&session.state), count);
                if let Some(data) = taken {
                    session.changed.notify_all();
                    return Ok(Some(Rmsg::Read { data }));
                }
                lock(&self.out).waiting.insert(tag);
                let (out, hold) = (Arc::clone(&self.out), self.shells.hold);
                std::thread::Builder::new()
                    .name("shell-read".into())
                    .spawn(move || {
                        let deadline = Instant::now().checked_add(hold);
                        let mut state = lock(&session.state);
                        let answer = loop {
                            if let Some(data) = take(&mut state, count) {
                                break Ok(Rmsg::Read { data });
                            }
                            let left = deadline.and_then(|deadline| deadline.checked_duration_since(Instant::now())).unwrap_or_default();
                            if left.is_zero() {
                                break Err(EAGAIN);
                            }
                            state = session.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
                        };
                        drop(state);
                        session.changed.notify_all();
                        let _ = answer_on(&out, tag, answer);
                    })
                    .map_err(|_| EAGAIN)?;
                return Ok(None);
            },
            _ => return Err(crate::ninep::client::libc_errno::EISDIR),
        };
        Ok(Some(Rmsg::Read { data }))
    }

    fn write(&self, fid: u32, data: &[u8]) -> Result<Rmsg, i32> {
        let (node, open) = self.fid(fid)?;
        let count = u32::try_from(data.len()).map_err(|_| EINVAL)?;
        match (node, open) {
            (_, false) => Err(EBADF),
            (Node::Data(n), true) => {
                let io = lock(&self.session(n)?.state).io.as_ref().map(File::try_clone).ok_or(EINVAL)?.map_err(|_| EINVAL)?;
                (&io).write_all(data).map_err(|e| e.raw_os_error().unwrap_or(EINVAL))?;
                Ok(Rmsg::Write { count })
            },
            (Node::Ctl(n), true) => {
                let session = self.session(n)?;
                let text = String::from_utf8_lossy(data);
                let mut left = text.as_ref();
                while !left.is_empty() {
                    // A shell's command is all that's left, of however many lines
                    let (line, rest) = match left.split_once('\n') {
                        _ if self.shells.kind == Kind::Shell && left.starts_with("start ") => (left.trim_end(), ""),
                        Some((line, rest)) => (line, rest),
                        None => (left, ""),
                    };
                    self.ctl(&session, line.trim())?;
                    left = rest;
                }
                Ok(Rmsg::Write { count })
            },
            _ => Err(EPERM),
        }
    }

    /// Do what a line written to a session's `ctl` says.
    fn ctl(&self, session: &Arc<Session>, line: &str) -> Result<(), i32> {
        let (word, rest) = line.split_once(' ').map_or((line, ""), |(word, rest)| (word, rest.trim()));
        match (self.shells.kind, word) {
            (_, "") => Ok(()),
            (_, "hangup") => {
                hang_up(&lock(&session.state));
                Ok(())
            },
            (Kind::Shell, word) => self.shell_ctl(session, word, rest),
            (Kind::Tunnel, "connect") => Shells::connect(session, rest.parse().ok().filter(|&port| port != 0).ok_or(EINVAL)?),
            (Kind::Tunnel, "eof") => {
                let io = lock(&session.state).io.as_ref().map(File::try_clone).ok_or(EINVAL)?.map_err(|_| EINVAL)?;
                rustix::net::shutdown(&io, rustix::net::Shutdown::Write).map_err(rustix::io::Errno::raw_os_error)
            },
            (Kind::Tunnel, _) => Err(EINVAL),
        }
    }

    /// Do what a line written to a shell's `ctl` says.
    fn shell_ctl(&self, session: &Arc<Session>, word: &str, rest: &str) -> Result<(), i32> {
        match word {
            "term" if !rest.is_empty() => {
                lock(&session.state).asked.term = Some(rest.to_owned());
                Ok(())
            },
            "size" => {
                let mut numbers = rest.split_whitespace().map(str::parse::<u16>);
                let (Some(Ok(rows)), Some(Ok(cols)), None) = (numbers.next(), numbers.next(), numbers.next()) else { return Err(EINVAL) };
                let mut state = lock(&session.state);
                state.asked.size = (rows, cols);
                let resized = state.io.as_ref().map(|pty| pty::resize(pty, (rows, cols)));
                drop(state);
                resized.transpose().map(drop).map_err(|_| EINVAL)
            },
            "pipes" => {
                lock(&session.state).asked.pipes = true;
                Ok(())
            },
            "start" => self.shells.start(session, (!rest.is_empty()).then(|| rest.to_owned())),
            "eof" => {
                let mut state = lock(&session.state);
                if state.asked.pipes {
                    // Its input's pipe closed, the shell reads its end
                    state.io = None;
                    return Ok(());
                }
                let io = state.io.as_ref().map(File::try_clone).ok_or(EINVAL)?.map_err(|_| EINVAL)?;
                drop(state);
                // ^D, an end of input to a terminal as it's set
                (&io).write_all(&[4]).map_err(|e| e.raw_os_error().unwrap_or(EINVAL))
            },
            _ => Err(EINVAL),
        }
    }

    fn getattr(&self, fid: u32) -> Result<Rmsg, i32> {
        let (node, _) = self.fid(fid)?;
        if let Some(n) = node.session() {
            self.session(n)?;
        }
        let mode = match node {
            Node::Root | Node::Dir(_) => 0o40_500,
            Node::Status(_) => 0o100_400,
            _ => 0o100_600,
        };
        let (uid, gid) = self.who().map_or((0, 0), |who| (who.1, self.shells.passwd.login(who.1).map_or(0, |login| login.gid)));
        Ok(Rmsg::Getattr(Box::new(Attr { valid: GETATTR_BASIC, qid: node.qid(), mode, uid, gid, nlink: 1, blksize: 4096, ..Attr::default() })))
    }

    fn readdir(&self, fid: u32, offset: u64, count: u32) -> Result<Rmsg, i32> {
        let (node, _) = self.fid(fid)?;
        let who = self.who()?;
        let entries: Vec<(Vec<u8>, Node)> = match node {
            Node::Root => {
                let mut mine: Vec<u32> = lock(&self.shells.sessions).values().filter(|session| &session.of == who).map(|session| session.n).collect();
                mine.sort_unstable();
                std::iter::once((b"clone".to_vec(), Node::Clone)).chain(mine.into_iter().map(|n| (n.to_string().into_bytes(), Node::Dir(n)))).collect()
            },
            Node::Dir(n) => {
                self.session(n)?;
                vec![(b"ctl".to_vec(), Node::Ctl(n)), (b"data".to_vec(), Node::Data(n)), (b"status".to_vec(), Node::Status(n))]
            },
            _ => return Err(ENOTDIR),
        };
        let listed: Vec<DirEntry> = entries
            .into_iter()
            .zip(1u64..)
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .map(|((name, node), offset)| DirEntry { qid: node.qid(), offset, kind: if node.qid().is_dir() { 4 } else { 8 }, name })
            .collect();
        Ok(Rmsg::Readdir { data: dirents(&listed, count).map_err(|_| EINVAL)?.0 })
    }

    fn clunk(&mut self, fid: u32) {
        if let Some((Node::Ctl(n), true)) = self.fids.remove(&fid) {
            self.shells.release(n);
        }
    }

    fn clunk_all(&mut self) {
        let fids: Vec<u32> = self.fids.keys().copied().collect();
        for fid in fids {
            self.clunk(fid);
        }
    }
}
