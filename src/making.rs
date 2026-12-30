//! Seeing what a command reads and writes in the soup, to say what it
//! made from what (`hk derive run`).
//!
//! The kernel tells a mount which thread asks for each thing. So a command
//! being watched has a file in `<repo>/making/`, named by the process that
//! runs it, and every mount of the repo notes there what any process under
//! that one opens, closes and renames. With nothing watched there's no
//! such directory, and looking for it is all an open costs.
//!
//! What's noted is judged once the command ends, by `Job`: conservatively,
//! as opening a file isn't using it, and what's said is signed. A shell's
//! commands are watched the same way (`jobs`), but what they make is only
//! kept here, to be said if the user says so (`seen`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub mod jobs;
pub mod seen;

/// Where in a repo what's being watched is noted.
pub const DIR: &str = "making";
/// The most parents looked through for one that's watched.
const DEEPEST: usize = 64;
/// How many fields an event is written as, each ended by a NUL: the job
/// it's of, then its own.
const FIELDS: usize = 6;
/// How much is noted before it's begun anew, so a shell open for weeks
/// doesn't fill the disk.
const LONGEST: u64 = 1 << 20;
/// The most files noted as read by one process: past it, all that counts is
/// that there were many.
const MANY: usize = 1000;

/// How a file stood, to tell if it's been changed since: its size, and
/// when it was last modified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    size: u64,
    secs: i64,
    nanos: i64,
}

impl Stamp {
    pub const fn new(size: u64, secs: i64, nanos: i64) -> Self {
        Self { size, secs, nanos }
    }

    pub fn at(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        Ok(Self::new(meta.size(), meta.mtime(), meta.mtime_nsec()))
    }

    fn written(self) -> String {
        format!("{} {} {}", self.size, self.secs, self.nanos)
    }

    fn parsed(text: &str) -> Option<Self> {
        let mut parts = text.split(' ');
        Some(Self { size: parts.next()?.parse().ok()?, secs: parts.next()?.parse().ok()?, nanos: parts.next()?.parse().ok()? })
    }
}

/// What a file was when it was read: its block, or how it stood if it
/// wasn't committed yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Was {
    pub block: Option<String>,
    pub stamp: Option<Stamp>,
}

/// An event, and the process group of who did it: in a shell, the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Noted {
    pub job: u32,
    pub event: Event,
}

/// Something a process of a watched command did. Paths are the soup's,
/// under `anchors/` or `cid/`, so they're the same however it's reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A file opened to read, or to change what's in it.
    Read { pid: u32, path: PathBuf, was: Was },
    /// A file opened to write, by its handle.
    Opened { pid: u32, path: PathBuf, file: String, mount: PathBuf },
    /// A file written to, by each process the first time it does, and what
    /// it's called: it needn't be the one that opened it, as a shell may
    /// open a file for what it runs.
    Wrote { pid: u32, file: String, name: String },
    /// A file emptied, as `>` does just after opening it.
    Emptied { pid: u32, path: PathBuf },
    /// A file open to write was closed by the last that had it.
    Closed { file: String },
    Moved { from: PathBuf, to: PathBuf },
}

impl Noted {
    fn written(&self) -> Vec<u8> {
        let path = |path: &Path| path.as_os_str().as_bytes().to_vec();
        let text = |text: &str| text.as_bytes().to_vec();
        let job = text(&self.job.to_string());
        let own: [Vec<u8>; 5] = match &self.event {
            Event::Read { pid, path: at, was } => [text("read"), text(&pid.to_string()), path(at), text(was.block.as_deref().unwrap_or_default()), text(&was.stamp.map(Stamp::written).unwrap_or_default())],
            Event::Opened { pid, path: at, file, mount } => [text("opened"), text(&pid.to_string()), path(at), text(file), path(mount)],
            Event::Wrote { pid, file, name } => [text("wrote"), text(&pid.to_string()), text(file), text(name), Vec::new()],
            Event::Emptied { pid, path: at } => [text("emptied"), text(&pid.to_string()), path(at), Vec::new(), Vec::new()],
            Event::Closed { file } => [text("closed"), text(file), Vec::new(), Vec::new(), Vec::new()],
            Event::Moved { from, to } => [text("moved"), path(from), path(to), Vec::new(), Vec::new()],
        };
        std::iter::once(job).chain(own).flat_map(|mut field| {
            field.push(0);
            field
        }).collect()
    }

    fn parsed(fields: &[&[u8]]) -> Option<Self> {
        let [job, kind, a, b, c, d] = fields else { return None };
        let path = |bytes: &[u8]| PathBuf::from(OsStr::from_bytes(bytes));
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let number = |bytes: &[u8]| std::str::from_utf8(bytes).ok().and_then(|number| number.parse().ok());
        let pid = || number(a);
        let event = match *kind {
            b"read" => Event::Read { pid: pid()?, path: path(b), was: Was { block: Some(text(c)).filter(|block| !block.is_empty()), stamp: Stamp::parsed(&text(d)) } },
            b"opened" => Event::Opened { pid: pid()?, path: path(b), file: text(c), mount: path(d) },
            b"wrote" => Event::Wrote { pid: pid()?, file: text(b), name: text(c) },
            b"emptied" => Event::Emptied { pid: pid()?, path: path(b) },
            b"closed" => Event::Closed { file: text(a) },
            b"moved" => Event::Moved { from: path(a), to: path(b) },
            _ => return None,
        };
        Some(Self { job: number(job)?, event })
    }
}

/// A process watched: what's noted of what's under it. Forgotten on drop.
#[derive(Debug)]
pub struct Watch {
    log: PathBuf,
    reading: File,
    /// What's noted in from now on, once what's been read of the other is
    /// all there is.
    next: Option<File>,
    /// What's been read of an event not all there yet.
    part: Vec<u8>,
    read: u64,
}

/// Wait for a child to end, reaping whatever else of this process's ends
/// meanwhile.
///
/// As a subreaper (see `Watch::start`) it's given the orphans of whatever
/// runs under it, which nothing else waits for: an `hk shell` was left
/// with eleven thousand of them as zombies. Only for a process with no
/// other child it waits for itself, whose status this would take.
pub fn wait_reaping(child: &std::process::Child) -> io::Result<std::process::ExitStatus> {
    use std::os::unix::process::ExitStatusExt as _;
    let pid = i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw).ok_or_else(|| io::Error::other("no such child"))?;
    loop {
        match rustix::process::wait(rustix::process::WaitOptions::empty()) {
            Ok(Some((ended, status))) if ended == pid => return Ok(std::process::ExitStatus::from_raw(status.as_raw())),
            Ok(_) | Err(rustix::io::Errno::INTR) => {},
            Err(e) => return Err(e.into()),
        }
    }
}

impl Watch {
    /// Watch what's run by this process from now on.
    pub fn start(repo: &Path) -> io::Result<Self> {
        let dir = repo.join(DIR);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {},
        }
        // What one that was killed left behind
        for (pid, log) in watched(&dir) {
            if !Path::new("/proc").join(pid.to_string()).exists() {
                let _ = fs::remove_file(log);
            }
        }
        let log = dir.join(std::process::id().to_string());
        File::create(&log)?;
        let reading = File::open(&log)?;
        // A command's children left by their own parent become this one's,
        // so they're still found to be under it
        rustix::process::set_child_subreaper(Some(rustix::process::getpid()))?;
        Ok(Self { log, reading, next: None, part: Vec::new(), read: 0 })
    }

    fn read_on(&mut self) -> io::Result<()> {
        let read = self.reading.read_to_end(&mut self.part)?;
        self.read = self.read.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        Ok(())
    }

    /// What's been noted since this was last asked.
    pub fn more(&mut self) -> io::Result<Vec<Noted>> {
        self.read_on()?;
        if let Some(next) = self.next.take() {
            self.reading = next;
            self.read = 0;
            self.read_on()?;
        }
        if self.read > LONGEST {
            // Replaced, so that there's always one to note in. What's being
            // noted in the old one as it goes is read the next time
            let new = self.log.with_extension("new");
            File::create(&new)?;
            self.next = Some(File::open(&new)?);
            fs::rename(&new, &self.log)?;
        }
        let mut found = Vec::new();
        let fields: Vec<&[u8]> = self.part.split_inclusive(|&byte| byte == 0).collect();
        let mut used = 0usize;
        for event in fields.chunks_exact(FIELDS) {
            if event.last().is_none_or(|last| !last.ends_with(&[0])) {
                break;
            }
            used = event.iter().fold(used, |used, field| used.saturating_add(field.len()));
            let event: Vec<&[u8]> = event.iter().map(|field| field.strip_suffix(&[0]).unwrap_or(field)).collect();
            found.extend(Noted::parsed(&event));
        }
        self.part.drain(..used);
        Ok(found)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.log);
        // Gone only if nothing else is watched
        if let Some(dir) = self.log.parent() {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// The processes watched in `dir`, and where each is noted.
fn watched(dir: &Path) -> HashMap<u32, PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return HashMap::new();
    };
    entries.filter_map(Result::ok).filter_map(|entry| Some((entry.file_name().to_str()?.parse().ok()?, entry.path()))).collect()
}

/// A process: its id and its group's, what it's called, and its parent's id.
struct Process {
    pid: u32,
    job: u32,
    name: String,
    parent: u32,
}

impl Process {
    /// The process a thread is of, as `/proc` says.
    fn of(thread: u32) -> Option<Self> {
        let status = fs::read(format!("/proc/{thread}/status")).ok()?;
        let status = String::from_utf8_lossy(&status);
        let said = |what: &str| status.lines().find_map(|line| line.strip_prefix(what)?.strip_prefix(":\t")).map(str::to_owned);
        let pid: u32 = said("Tgid")?.parse().ok()?;
        let group = rustix::process::getpgid(rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)).ok()?;
        Some(Self { pid, job: u32::try_from(group.as_raw_nonzero().get()).ok()?, name: said("Name")?, parent: said("PPid")?.parse().ok()? })
    }
}

/// A process of a watched command, and where what it does is noted.
pub struct Asker {
    pub pid: u32,
    job: u32,
    log: PathBuf,
}

impl Asker {
    /// Note what it's done. Nothing that asked for it fails for this.
    pub fn note(&self, event: Event) {
        note(&self.log, &Noted { job: self.job, event });
    }
}

fn note(log: &Path, event: &Noted) {
    // Never made here: it's gone once nobody's watching. Written at once,
    // so that what several threads note isn't mixed
    let noted = OpenOptions::new().append(true).open(log).and_then(|mut log| log.write_all(&event.written()));
    if let Err(e) = noted
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("noting what a command does, in {}: {e}", log.display());
    }
}

/// A mount's side: who's asking, and the files watched commands have open
/// to write.
#[derive(Debug, Default)]
pub struct Watching {
    dir: Option<PathBuf>,
    open: Mutex<HashMap<u64, Writing>>,
}

/// A file a watched command has open to write: where that's noted, and
/// which threads have written to it so far.
#[derive(Debug)]
struct Writing {
    log: PathBuf,
    threads: BTreeSet<u32>,
}

impl Watching {
    pub fn new(repo: &Path) -> Self {
        Self { dir: Some(repo.join(DIR)), open: Mutex::default() }
    }

    fn open(&self) -> MutexGuard<'_, HashMap<u64, Writing>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The process a thread's of, if it's one of a command watched: by the
    /// nearest above it that's watching.
    pub fn asker(&self, thread: u32) -> Option<Asker> {
        let watched = watched(self.dir.as_ref()?);
        if watched.is_empty() {
            return None;
        }
        let asking = Process::of(thread)?;
        let mut parent = asking.parent;
        for _ in 0..DEEPEST {
            if let Some(log) = watched.get(&parent) {
                return Some(Asker { pid: asking.pid, job: asking.job, log: log.clone() });
            }
            if parent <= 1 {
                return None;
            }
            parent = Process::of(parent)?.parent;
        }
        None
    }

    /// A handle's name, told apart from another mount's.
    fn file(fh: u64) -> String {
        format!("{}.{fh}", std::process::id())
    }

    /// Note a file opened to write.
    pub fn opened(&self, asker: &Asker, fh: u64, path: PathBuf, mount: &Path) {
        self.open().insert(fh, Writing { log: asker.log.clone(), threads: BTreeSet::new() });
        asker.note(Event::Opened { pid: asker.pid, path, file: Self::file(fh), mount: mount.to_path_buf() });
    }

    /// Note a file being written to, if it's one watched, the first time a
    /// thread does.
    pub fn wrote(&self, fh: u64, thread: u32) {
        let log = self.open().get_mut(&fh).and_then(|writing| writing.threads.insert(thread).then(|| writing.log.clone()));
        if let Some(log) = log
            && let Some(Process { pid, job, name, .. }) = Process::of(thread)
        {
            note(&log, &Noted { job, event: Event::Wrote { pid, file: Self::file(fh), name } });
        }
    }

    /// Note a file closed, if it's one watched.
    pub fn closed(&self, fh: u64) {
        let writing = self.open().remove(&fh);
        if let Some(writing) = writing {
            note(&writing.log, &Noted { job: 0, event: Event::Closed { file: Self::file(fh) } });
        }
    }
}

/// A file a command read, and what it was then.
pub type Source = (PathBuf, Was);

/// What a file a command wrote was made from, as far as can be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    /// What wrote it read only this.
    One(Source),
    /// What wrote it read several, any of which may be only its settings.
    Several(BTreeMap<PathBuf, Was>),
    /// What wrote it read what was there before.
    Itself,
    /// Nothing the command read is in the soup.
    Nothing,
    /// Something still has it open.
    Open,
}

/// A file a command wrote, where it is once the command's done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub path: PathBuf,
    /// Where the mount it was written through is.
    pub mount: PathBuf,
    /// What the process that wrote it is called.
    pub by: Option<String>,
    pub from: From,
}

#[derive(Debug, Default)]
struct Output {
    /// Those that opened it to write, which wrote it if none's seen to
    /// have: what's written through a memory map isn't seen.
    openers: BTreeSet<u32>,
    writers: BTreeSet<u32>,
    by: Option<String>,
    files: BTreeSet<String>,
    mount: PathBuf,
}

impl Output {
    fn pids(&self) -> &BTreeSet<u32> {
        if self.writers.is_empty() { &self.openers } else { &self.writers }
    }
}

/// The paths that are this one or under it.
fn under<T>(paths: &BTreeMap<PathBuf, T>, top: &Path) -> Vec<PathBuf> {
    paths.range::<Path, _>((std::ops::Bound::Included(top), std::ops::Bound::Unbounded)).map(|(path, _)| path).take_while(|path| path.starts_with(top)).cloned().collect()
}

/// Where something is once what it's in, or it, is moved.
fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
}

/// What a command has done so far, and what it's made from what.
///
/// A file is said to be from another only if what wrote it read one file of
/// the soup and no more, or read none and the whole command read one, as at
/// the end of a pipe. A program that reads its settings too is of two, and
/// which it's from isn't known.
#[derive(Debug, Default)]
pub struct Job {
    reads: BTreeMap<u32, BTreeMap<PathBuf, Was>>,
    outputs: BTreeMap<PathBuf, Output>,
    open: BTreeSet<String>,
    /// Where each file it's had open to write is now.
    paths: HashMap<String, PathBuf>,
}

impl Job {
    /// Whether anything it wrote is still open.
    pub fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    pub fn add(&mut self, event: Event) {
        match event {
            // What it wrote itself, read back, is no source of it
            Event::Read { pid, path, .. } if self.outputs.get(&path).is_some_and(|output| output.pids().contains(&pid)) => {},
            Event::Read { pid, path, was } => {
                let reads = self.reads.entry(pid).or_default();
                if reads.len() < MANY {
                    reads.entry(path).or_insert(was);
                }
            },
            Event::Opened { pid, path, file, mount } => {
                self.paths.insert(file.clone(), path.clone());
                let output = self.outputs.entry(path).or_default();
                output.openers.insert(pid);
                output.files.insert(file.clone());
                output.mount = mount;
                self.open.insert(file);
            },
            Event::Wrote { pid, file, name } => {
                if let Some(output) = self.paths.get(&file).and_then(|path| self.outputs.get_mut(path)) {
                    output.writers.insert(pid);
                    output.by = Some(name);
                }
            },
            // Opened only to be written anew
            Event::Emptied { pid, path } => {
                if let Some(reads) = self.reads.get_mut(&pid) {
                    reads.remove(&path);
                }
            },
            Event::Closed { file } => {
                self.open.remove(&file);
            },
            Event::Moved { from, to } => {
                for path in under(&self.outputs, &from) {
                    if let (Some(output), Some(now)) = (self.outputs.remove(&path), moved(&path, &from, &to)) {
                        self.paths.extend(output.files.iter().map(|file| (file.clone(), now.clone())));
                        self.outputs.insert(now, output);
                    }
                }
            },
        }
    }

    /// What it's made, and from what.
    pub fn made(self) -> Vec<Made> {
        let Self { reads, outputs, open, .. } = self;
        let gathered = |reads: Vec<&BTreeMap<PathBuf, Was>>| -> BTreeMap<PathBuf, Was> { reads.into_iter().flatten().map(|(path, was)| (path.clone(), was.clone())).collect() };
        let all = gathered(reads.values().collect());
        outputs.into_iter().map(|(path, output)| {
            let own = gathered(output.pids().iter().filter_map(|pid| reads.get(pid)).collect());
            let sources = if own.is_empty() { &all } else { &own };
            let from = if output.files.iter().any(|file| open.contains(file)) {
                From::Open
            } else if sources.contains_key(&path) {
                From::Itself
            } else {
                let mut each = sources.iter();
                match (each.next(), each.next()) {
                    (None, _) => From::Nothing,
                    (Some((source, was)), None) => From::One((source.clone(), was.clone())),
                    _ => From::Several(sources.clone()),
                }
            };
            Made { path, mount: output.mount, by: output.by, from }
        }).collect()
    }
}

/// What became of a file that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// It isn't there any more.
    Gone,
    Empty,
    /// It, or what it's from, isn't committed yet.
    Waiting,
    /// It's the same block as what it's from.
    Copy,
    /// What it's from was changed before it was committed, or it's from
    /// nothing that's known.
    Unknown,
    Made { block: String, from: Vec<(PathBuf, String)> },
}

/// Find the blocks of a file made and of what it's from, as the mount says
/// they are now.
pub fn settle(made: &Made) -> Settled {
    let at = made.mount.join(&made.path);
    match fs::symlink_metadata(&at) {
        Err(_) => return Settled::Gone,
        Ok(meta) if meta.len() == 0 => return Settled::Empty,
        Ok(_) => {},
    }
    let Ok(block) = block_at(&at) else { return Settled::Gone };
    let Some(block) = block else { return Settled::Waiting };
    let sources: Vec<(&PathBuf, &Was)> = match &made.from {
        From::One((path, was)) => vec![(path, was)],
        From::Several(read) => read.iter().collect(),
        From::Itself | From::Nothing | From::Open => return Settled::Unknown,
    };
    let mut from = Vec::new();
    for (path, was) in sources {
        let source = if let Some(block) = &was.block { block.clone() } else {
            let at = made.mount.join(path);
            if was.stamp.is_none() || Stamp::at(&at).ok() != was.stamp {
                return Settled::Unknown;
            }
            match block_at(&at) {
                Ok(Some(block)) => block,
                Ok(None) => return Settled::Waiting,
                Err(_) => return Settled::Unknown,
            }
        };
        if source == block {
            return Settled::Copy;
        }
        from.push((path.clone(), source));
    }
    Settled::Made { block, from }
}

/// The block a file is, as the mount it's reached through says: none if
/// what's been written there isn't committed yet.
pub fn block_at(path: &Path) -> io::Result<Option<String>> {
    let mut said = vec![0; 256];
    match rustix::fs::getxattr(path, "user.hk.cid", said.as_mut_slice()) {
        Ok(len) => {
            said.truncate(len);
            Ok(Some(std::ffi::OsString::from_vec(said).to_string_lossy().into_owned()))
        },
        Err(rustix::io::Errno::NODATA) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Leave an interrupt from the terminal to the command being run.
///
/// It gets it too, so what it made is still judged once it ends. The same
/// goes for the terminal being closed, and for what's said after a
/// shell that had the terminal to itself.
pub fn leave_signals() {
    for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTTOU] {
        // SAFETY: ignoring a signal runs no code of ours
        unsafe {
            libc::signal(signal, libc::SIG_IGN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn was(path: &str) -> Was {
        Was { block: Some(format!("was {path}")), stamp: None }
    }

    fn read(pid: u32, path: &str) -> Event {
        Event::Read { pid, path: path.into(), was: was(path) }
    }

    /// Opened, written to by `name` and closed.
    fn wrote(pid: u32, path: &str, name: &str) -> Vec<Event> {
        let file = format!("{pid} {path}");
        vec![
            Event::Opened { pid, path: path.into(), file: file.clone(), mount: "/soup".into() },
            Event::Wrote { pid, file: file.clone(), name: name.into() },
            Event::Closed { file },
        ]
    }

    fn one(path: &str) -> From {
        From::One((path.into(), was(path)))
    }

    fn made(events: &[Vec<Event>]) -> Vec<Made> {
        let mut job = Job::default();
        events.concat().into_iter().for_each(|event| job.add(event));
        job.made()
    }

    fn judged(events: &[Vec<Event>]) -> Vec<(String, From)> {
        made(events).into_iter().map(|made| (made.path.display().to_string(), made.from)).collect()
    }

    #[test]
    fn what_s_made_is_from_the_one_file_read() {
        let pdf = judged(&[vec![read(5, "a.md")], wrote(5, "a.pdf", "pandoc")]);
        assert_eq!(pdf, [("a.pdf".into(), one("a.md"))]);
        // Its settings may be the one that matters, or not
        let several = judged(&[vec![read(5, "a.md"), read(5, "conf")], wrote(5, "a.pdf", "pandoc")]);
        assert_eq!(several, [("a.pdf".into(), From::Several([("a.md".into(), was("a.md")), ("conf".into(), was("conf"))].into()))]);
        assert_eq!(judged(&[wrote(5, "log", "date")]), [("log".into(), From::Nothing)]);
        // Each process of a command is judged by what it read itself
        let each = judged(&[vec![read(5, "a.md")], wrote(5, "a.pdf", "pandoc"), vec![read(6, "b.md")], wrote(6, "b.pdf", "pandoc")]);
        assert_eq!(each, [("a.pdf".into(), one("a.md")), ("b.pdf".into(), one("b.md"))]);
        // The end of a pipe read nothing itself
        assert_eq!(judged(&[vec![read(5, "a")], wrote(6, "a.gz", "gzip")]), [("a.gz".into(), one("a"))]);
        assert!(matches!(judged(&[vec![read(5, "a"), read(7, "b")], wrote(6, "ab.gz", "gzip")])[0].1, From::Several(_)));
    }

    #[test]
    fn what_s_changed_in_place_is_from_itself() {
        // As `sed -i` does, beside its settings
        let moved = Event::Moved { from: "tmp".into(), to: "a".into() };
        assert_eq!(judged(&[vec![read(5, "a"), read(5, "conf")], wrote(5, "tmp", "sed"), vec![moved]]), [("a".into(), From::Itself)]);
        // Made again, it's not from what it was
        let emptied = Event::Emptied { pid: 5, path: "a.pdf".into() };
        assert_eq!(judged(&[vec![read(5, "a.pdf")], wrote(5, "a.pdf", "sh"), vec![emptied, read(5, "a.md")]]), [("a.pdf".into(), one("a.md"))]);
        // Nor from what it wrote there itself, read back
        assert_eq!(judged(&[vec![read(5, "a.md")], wrote(5, "a.pdf", "x"), vec![read(5, "a.pdf")]]), [("a.pdf".into(), one("a.md"))]);
    }

    #[test]
    fn what_s_made_is_found_where_it_was_moved_and_by_whom() {
        let moved = Event::Moved { from: "new".into(), to: "done".into() };
        // A shell opened it for what it ran, having read its script
        let mut opened = wrote(4, "new/x", "sh");
        opened[1] = Event::Wrote { pid: 5, file: "4 new/x".into(), name: "gzip".into() };
        let found = made(&[vec![read(4, "script"), read(5, "a")], opened, vec![moved]]);
        assert_eq!(found, [Made { path: "done/x".into(), mount: "/soup".into(), by: Some("gzip".into()), from: one("a") }]);
        let open = judged(&[vec![read(5, "a")], wrote(5, "b", "x")[..2].to_vec()]);
        assert_eq!(open, [("b".into(), From::Open)]);
    }

    #[test]
    fn what_s_noted_is_read_back_whatever_its_name() {
        let scratch = crate::testutil::Scratch::new("making");
        let mut watch = Watch::start(scratch.path()).expect("watch");
        let events = [
            Event::Read { pid: 1, path: "a\nb\tc".into(), was: Was { block: None, stamp: Some(Stamp::new(7, -1, 5)) } },
            Event::Read { pid: 1, path: "d".into(), was: was("d") },
            Event::Opened { pid: 2, path: "anchors/x".into(), file: "3.4".into(), mount: "/soup".into() },
            Event::Emptied { pid: 2, path: "anchors/x".into() },
            Event::Wrote { pid: 5, file: "3.4".into(), name: "cat".into() },
            Event::Closed { file: "3.4".into() },
            Event::Moved { from: "x".into(), to: "y".into() },
        ];
        let events = events.map(|event| Noted { job: 9, event });
        for event in &events {
            note(&watch.log, event);
        }
        assert_eq!(watch.more().expect("events"), events);
        assert_eq!(watch.more().expect("events"), [], "each once");
        // However much there is, however it comes
        let big = Noted { job: 1, event: Event::Read { pid: 2, path: "x".repeat(300_000).into(), was: Was::default() } };
        for round in 0..20 {
            let file = OpenOptions::new().append(true).open(&watch.log).expect("log");
            let (first, rest) = (&big.written()[..100], &big.written()[100..]);
            (&file).write_all(first).expect("write");
            assert_eq!(watch.more().expect("events"), [], "round {round}: not all there");
            (&file).write_all(rest).expect("write");
            assert_eq!(watch.more().expect("events"), std::slice::from_ref(&big), "round {round}");
        }
        assert!(fs::metadata(&watch.log).expect("log").len() <= 2 * LONGEST, "begun anew");
        // This process is watching, not watched; what it runs is watched
        let watching = Watching::new(scratch.path());
        assert!(watching.asker(std::process::id()).is_none());
        let mut child = std::process::Command::new("sleep").arg("30").spawn().expect("sleep");
        assert_eq!(watching.asker(child.id()).map(|asker| asker.pid), Some(child.id()));
        drop(watch);
        assert!(watching.asker(child.id()).is_none());
        assert!(!scratch.path().join(DIR).exists(), "nothing left once nothing's watched");
        child.kill().and_then(|()| child.wait()).expect("reap");
    }
}
