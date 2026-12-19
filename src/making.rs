//! Seeing what a command reads and writes in the soup, to say what it
//! made from what (`hk derive run`).
//!
//! The kernel tells a mount which thread asks for each thing. So a command
//! being watched has a file in `<repo>/making/`, named by the process that
//! runs it, and every mount of the repo notes there what any process under
//! that one opens, closes and renames. With nothing watched there's no
//! such directory, and looking for it is all an open costs.
//!
//! What's noted is judged once the command ends, by `made`: conservatively,
//! as opening a file isn't using it, and what's said is signed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Where in a repo what's being watched is noted.
pub const DIR: &str = "making";
/// The most parents looked through for one that's watched.
const DEEPEST: usize = 64;
/// How many fields an event is written as, each ended by a NUL.
const FIELDS: usize = 5;

/// Something a process of a watched command did. Paths are the soup's,
/// under `anchors/` or `cid/`, so they're the same however it's reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A file opened to read, or to change what's in it, and the block it
    /// was, if it was one yet.
    Read { pid: u32, path: PathBuf, was: Option<String> },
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

impl Event {
    fn written(&self) -> Vec<u8> {
        let path = |path: &Path| path.as_os_str().as_bytes().to_vec();
        let text = |text: &str| text.as_bytes().to_vec();
        let fields: [Vec<u8>; FIELDS] = match self {
            Self::Read { pid, path: at, was } => [text("read"), text(&pid.to_string()), path(at), text(was.as_deref().unwrap_or_default()), Vec::new()],
            Self::Opened { pid, path: at, file, mount } => [text("opened"), text(&pid.to_string()), path(at), text(file), path(mount)],
            Self::Wrote { pid, file, name } => [text("wrote"), text(&pid.to_string()), text(file), text(name), Vec::new()],
            Self::Emptied { pid, path: at } => [text("emptied"), text(&pid.to_string()), path(at), Vec::new(), Vec::new()],
            Self::Closed { file } => [text("closed"), text(file), Vec::new(), Vec::new(), Vec::new()],
            Self::Moved { from, to } => [text("moved"), path(from), path(to), Vec::new(), Vec::new()],
        };
        fields.into_iter().flat_map(|mut field| {
            field.push(0);
            field
        }).collect()
    }

    fn parsed(fields: &[&[u8]]) -> Option<Self> {
        let [kind, a, b, c, d] = fields else { return None };
        let path = |bytes: &[u8]| PathBuf::from(OsStr::from_bytes(bytes));
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let pid = || std::str::from_utf8(a).ok().and_then(|pid| pid.parse().ok());
        Some(match *kind {
            b"read" => Self::Read { pid: pid()?, path: path(b), was: Some(text(c)).filter(|was| !was.is_empty()) },
            b"opened" => Self::Opened { pid: pid()?, path: path(b), file: text(c), mount: path(d) },
            b"wrote" => Self::Wrote { pid: pid()?, file: text(b), name: text(c) },
            b"emptied" => Self::Emptied { pid: pid()?, path: path(b) },
            b"closed" => Self::Closed { file: text(a) },
            b"moved" => Self::Moved { from: path(a), to: path(b) },
            _ => return None,
        })
    }
}

/// A process watched: what's noted of what's under it. Forgotten on drop.
#[derive(Debug)]
pub struct Watch {
    log: PathBuf,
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
        // A command's children left by their own parent become this one's,
        // so they're still found to be under it
        rustix::process::set_child_subreaper(Some(rustix::process::getpid()))?;
        Ok(Self { log })
    }

    /// What's been noted so far.
    pub fn events(&self) -> io::Result<Vec<Event>> {
        let noted = fs::read(&self.log)?;
        let fields: Vec<&[u8]> = noted.split(|&byte| byte == 0).collect();
        Ok(fields.chunks_exact(FIELDS).filter_map(Event::parsed).collect())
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

/// A process: its id, what it's called, and its parent's id.
struct Process {
    pid: u32,
    name: String,
    parent: u32,
}

impl Process {
    /// The process a thread is of, as `/proc` says.
    fn of(thread: u32) -> Option<Self> {
        let status = fs::read(format!("/proc/{thread}/status")).ok()?;
        let status = String::from_utf8_lossy(&status);
        let said = |what: &str| status.lines().find_map(|line| line.strip_prefix(what)?.strip_prefix(":\t")).map(str::to_owned);
        Some(Self { pid: said("Tgid")?.parse().ok()?, name: said("Name")?, parent: said("PPid")?.parse().ok()? })
    }
}

/// A process of a watched command, and where what it does is noted.
pub struct Asker {
    pub pid: u32,
    log: PathBuf,
}

impl Asker {
    /// Note what it's done. Nothing that asked for it fails for this.
    pub fn note(&self, event: &Event) {
        note(&self.log, event);
    }
}

fn note(log: &Path, event: &Event) {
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
                return Some(Asker { pid: asking.pid, log: log.clone() });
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
        asker.note(&Event::Opened { pid: asker.pid, path, file: Self::file(fh), mount: mount.to_path_buf() });
    }

    /// Note a file being written to, if it's one watched, the first time a
    /// thread does.
    pub fn wrote(&self, fh: u64, thread: u32) {
        let log = self.open().get_mut(&fh).and_then(|writing| writing.threads.insert(thread).then(|| writing.log.clone()));
        if let Some(log) = log
            && let Some(Process { pid, name, .. }) = Process::of(thread)
        {
            note(&log, &Event::Wrote { pid, file: Self::file(fh), name });
        }
    }

    /// Note a file closed, if it's one watched.
    pub fn closed(&self, fh: u64) {
        let writing = self.open().remove(&fh);
        if let Some(writing) = writing {
            note(&writing.log, &Event::Closed { file: Self::file(fh) });
        }
    }
}

/// A file a command read, and the block it was then, if it was one.
pub type Source = (PathBuf, Option<String>);

/// What a file a command wrote was made from, as far as can be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    /// What wrote it read only this.
    One(Source),
    /// What wrote it read several, any of which may be only its settings.
    Several(BTreeSet<PathBuf>),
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

/// What a command made from what.
///
/// A file is said to be from another only if what wrote it read one file of the soup and no more, or read none
/// and the whole command read one, as at the end of a pipe. A program that
/// reads its settings too is of two, and which it's from isn't known.
pub fn made(events: &[Event]) -> Vec<Made> {
    let mut reads: BTreeMap<u32, BTreeMap<PathBuf, Option<String>>> = BTreeMap::new();
    let mut outputs: BTreeMap<PathBuf, Output> = BTreeMap::new();
    let mut open: BTreeSet<&str> = BTreeSet::new();
    for event in events {
        match event {
            // What it wrote itself, read back, is no source of it
            Event::Read { pid, path, .. } if outputs.get(path).is_some_and(|output| output.pids().contains(pid)) => {},
            Event::Read { pid, path, was } => {
                reads.entry(*pid).or_default().entry(path.clone()).or_insert_with(|| was.clone());
            },
            Event::Opened { pid, path, file, mount } => {
                let output = outputs.entry(path.clone()).or_default();
                output.openers.insert(*pid);
                output.files.insert(file.clone());
                output.mount.clone_from(mount);
                open.insert(file);
            },
            Event::Wrote { pid, file, name } => {
                if let Some(output) = outputs.values_mut().find(|output| output.files.contains(file)) {
                    output.writers.insert(*pid);
                    output.by = Some(name.clone());
                }
            },
            // Opened only to be written anew
            Event::Emptied { pid, path } => {
                if let Some(reads) = reads.get_mut(pid) {
                    reads.remove(path);
                }
            },
            Event::Closed { file } => {
                open.remove(file.as_str());
            },
            Event::Moved { from, to } => {
                let moving: Vec<PathBuf> = outputs.keys().filter(|path| path.starts_with(from)).cloned().collect();
                for path in moving {
                    if let (Some(output), Ok(rest)) = (outputs.remove(&path), path.strip_prefix(from)) {
                        outputs.insert(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) }, output);
                    }
                }
            },
        }
    }
    let all: BTreeMap<PathBuf, Option<String>> = reads.values().flatten().map(|(path, was)| (path.clone(), was.clone())).collect();
    outputs.into_iter().map(|(path, output)| {
        let own: BTreeMap<PathBuf, Option<String>> = output.pids().iter().filter_map(|pid| reads.get(pid)).flatten().map(|(path, was)| (path.clone(), was.clone())).collect();
        let sources = if own.is_empty() { &all } else { &own };
        let from = if output.files.iter().any(|file| open.contains(file.as_str())) {
            From::Open
        } else if sources.contains_key(&path) {
            From::Itself
        } else {
            let mut each = sources.iter();
            match (each.next(), each.next()) {
                (None, _) => From::Nothing,
                (Some((source, was)), None) => From::One((source.clone(), was.clone())),
                _ => From::Several(sources.keys().cloned().collect()),
            }
        };
        Made { path, mount: output.mount, by: output.by, from }
    }).collect()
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

/// Leave an interrupt from the terminal to the command being run, which
/// gets it too, so that what it made is still judged once it ends.
pub fn leave_interrupts() {
    for signal in [libc::SIGINT, libc::SIGQUIT] {
        // SAFETY: ignoring a signal runs no code of ours
        unsafe {
            libc::signal(signal, libc::SIG_IGN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pid: u32, path: &str) -> Event {
        Event::Read { pid, path: path.into(), was: Some(format!("was {path}")) }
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
        From::One((path.into(), Some(format!("was {path}"))))
    }

    fn judged(events: &[Vec<Event>]) -> Vec<(String, From)> {
        made(&events.concat()).into_iter().map(|made| (made.path.display().to_string(), made.from)).collect()
    }

    #[test]
    fn what_s_made_is_from_the_one_file_read() {
        let pdf = judged(&[vec![read(5, "a.md")], wrote(5, "a.pdf", "pandoc")]);
        assert_eq!(pdf, [("a.pdf".into(), one("a.md"))]);
        // Its settings may be the one that matters, or not
        let several = judged(&[vec![read(5, "a.md"), read(5, "conf")], wrote(5, "a.pdf", "pandoc")]);
        assert_eq!(several, [("a.pdf".into(), From::Several(["a.md".into(), "conf".into()].into()))]);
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
        let found = made(&[vec![read(4, "script"), read(5, "a")], opened, vec![moved]].concat());
        assert_eq!(found, [Made { path: "done/x".into(), mount: "/soup".into(), by: Some("gzip".into()), from: one("a") }]);
        let open = judged(&[vec![read(5, "a")], wrote(5, "b", "x")[..2].to_vec()]);
        assert_eq!(open, [("b".into(), From::Open)]);
    }

    #[test]
    fn what_s_noted_is_read_back_whatever_its_name() {
        let scratch = crate::testutil::Scratch::new("making");
        let watch = Watch::start(scratch.path()).expect("watch");
        let events = [
            Event::Read { pid: 1, path: "a\nb\tc".into(), was: None },
            Event::Opened { pid: 2, path: "anchors/x".into(), file: "3.4".into(), mount: "/soup".into() },
            Event::Emptied { pid: 2, path: "anchors/x".into() },
            Event::Wrote { pid: 5, file: "3.4".into(), name: "cat".into() },
            Event::Closed { file: "3.4".into() },
            Event::Moved { from: "x".into(), to: "y".into() },
        ];
        for event in &events {
            note(&watch.log, event);
        }
        assert_eq!(watch.events().expect("events"), events);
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
