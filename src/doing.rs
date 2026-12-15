//! What a repo's `hk` processes are doing, for `hk node activity`: what
//! `/proc` shows of each, asking it nothing, and what each says it's doing.
//!
//! `/proc` shows any build: each thread's state (running, sleeping, or
//! waiting on the disk, and in what), how much of a core it's used and how
//! much it's read and written in a moment, and which of the repo's files it
//! has open. Who holds the database is in `/proc/locks`: `SQLite` locks
//! bytes of the `-shm` file, byte 120 to write, 121 to checkpoint, 123 to
//! 127 to read a snapshot, and 128 while it's open at all.
//!
//! A node or mount also says what it's busy with, in `<repo>/doing/<pid>`:
//! each task underway and since when, and each that's found the database
//! busy, how often and when last. It's written at most once a second, when
//! it's changed, so saying so costs next to nothing.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Where in a repo processes say what they're doing.
pub const DIR: &str = "doing";

/// What this process says it's doing.
struct Said {
    next: u64,
    /// Each task underway, by its id: since when (ms since the epoch), and
    /// what it is.
    doing: BTreeMap<u64, (u64, String)>,
    /// Each task that's found the database busy: how often, and when last.
    waited: BTreeMap<String, (u64, u64)>,
    changed: bool,
}

static SAID: Mutex<Said> = Mutex::new(Said { next: 0, doing: BTreeMap::new(), waited: BTreeMap::new(), changed: false });

/// Where this process says it, once it's said to.
static REPORTING: OnceLock<PathBuf> = OnceLock::new();

fn said() -> MutexGuard<'static, Said> {
    SAID.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

/// One line's worth: no tabs or newlines.
fn flat(what: &str) -> String {
    what.replace(['\t', '\n'], " ")
}

/// How long a task may take before it's logged, with how long it took,
/// as what may be keeping what's waiting on it waiting.
const SLOW: std::time::Duration = std::time::Duration::from_secs(1);

/// A task underway, until it's dropped: its id, and when it started.
#[must_use = "a task's underway only while this is held"]
pub struct Doing(u64, std::time::Instant);

/// Say a task's underway, until what's returned is dropped.
pub fn now(what: impl AsRef<str>) -> Doing {
    let what = flat(what.as_ref());
    let mut said = said();
    let id = said.next;
    said.next = said.next.wrapping_add(1);
    said.doing.insert(id, (now_ms(), what));
    said.changed = true;
    drop(said);
    Doing(id, std::time::Instant::now())
}

impl Drop for Doing {
    fn drop(&mut self) {
        let mut said = said();
        let done = said.doing.remove(&self.0);
        said.changed = true;
        drop(said);
        let took = self.1.elapsed();
        if took >= SLOW
            && let Some((_, what)) = done
        {
            eprintln!("{what} took {} ms", took.as_millis());
        }
    }
}

/// Say a task found the database busy, and goes on later.
pub fn waited(what: &str) {
    let mut said = said();
    let at = now_ms();
    let entry = said.waited.entry(flat(what)).or_insert((0, at));
    *entry = (entry.0.saturating_add(1), at);
    said.changed = true;
}

/// What's said, as it's written.
fn render(said: &Said) -> String {
    let doing = said.doing.values().map(|(since, what)| format!("doing\t{since}\t{what}\n"));
    let waited = said.waited.iter().map(|(what, (times, last))| format!("waited\t{times}\t{last}\t{what}\n"));
    doing.chain(waited).collect()
}

/// Say what this process is doing in `repo` from now on, for as long as it
/// runs, clearing what processes now gone said there.
pub fn report(repo: &Path) {
    let dir = repo.join(DIR);
    if let Err(e) = fs::create_dir_all(&dir) {
        return eprintln!("not saying what this is doing, in {}: {e}", dir.display());
    }
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let gone = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()).is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists());
        if gone {
            let _ = fs::remove_file(entry.path());
        }
    }
    let file = dir.join(std::process::id().to_string());
    if REPORTING.set(file.clone()).is_err() {
        return;
    }
    said().changed = true;
    let spawned = std::thread::Builder::new().name("doing".into()).spawn(move || {
        let temp = file.with_extension("new");
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let mut said = said();
            if !said.changed {
                continue;
            }
            said.changed = false;
            let text = render(&said);
            drop(said);
            if let Err(e) = fs::write(&temp, text).and_then(|()| fs::rename(&temp, &file)) {
                eprintln!("not saying what this is doing, in {}: {e}", file.display());
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("not saying what this is doing: {e}");
    }
}

/// How long something's lasted, for people: `3s`, `15m 3s`, `2h 5m`.
pub fn lasting(ms: u64) -> String {
    let secs = ms / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// Milliseconds since the epoch, now, to tell how long what's told has lasted.
pub fn now_millis() -> u64 {
    now_ms()
}

/// What a process said it's doing.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Told {
    /// Each task underway: since when (ms since the epoch), and what.
    pub doing: Vec<(u64, String)>,
    /// Each task that found the database busy: how often, when last, and what.
    pub waited: Vec<(u64, u64, String)>,
}

/// What process `pid` last said it's doing in `repo`, if it's said since it
/// started (seconds since the epoch), so not one before it of the same pid.
pub fn told(repo: &Path, pid: u32, started: Option<i64>) -> Option<Told> {
    let path = repo.join(DIR).join(pid.to_string());
    let meta = fs::metadata(&path).ok()?;
    if started.is_some_and(|started| meta.mtime() < started) {
        return None;
    }
    Some(parse(&fs::read_to_string(path).ok()?))
}

fn parse(text: &str) -> Told {
    let mut told = Told::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.splitn(4, '\t').collect();
        match fields.as_slice() {
            ["doing", since, what] => {
                if let Ok(since) = since.parse() {
                    told.doing.push((since, (*what).to_owned()));
                }
            },
            ["waited", times, last, what] => {
                if let (Ok(times), Ok(last)) = (times.parse(), last.parse()) {
                    told.waited.push((times, last, (*what).to_owned()));
                }
            },
            _ => {},
        }
    }
    told
}

/// A thread, as `/proc` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub name: String,
    /// `R` running, `S` sleeping, `D` waiting on the disk, `I` idle, and so on.
    pub state: char,
    /// The kernel function it's waiting in, if it's waiting.
    pub wchan: String,
}

/// A process, as `/proc` shows it over a moment.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub threads: Vec<Thread>,
    /// How much of one core it used, in percent.
    pub cpu: u64,
    /// Bytes a second it read from the disk, and wrote.
    pub read: u64,
    pub written: u64,
    /// The repo's files it has open, but its database's, within the repo.
    pub open: Vec<PathBuf>,
}

/// A process's counters at a moment: clock ticks used, and bytes read and
/// written.
fn counters(pid: u32) -> Option<(u64, u64, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = after.split_whitespace().collect();
    // utime and stime, the 14th and 15th fields, counted from the state, the 3rd
    let ticks = fields.get(11)?.parse::<u64>().ok()?.saturating_add(fields.get(12)?.parse::<u64>().ok()?);
    let io = fs::read_to_string(format!("/proc/{pid}/io")).unwrap_or_default();
    let field = |name: &str| io.lines().find_map(|line| line.strip_prefix(name)?.trim().parse::<u64>().ok()).unwrap_or_default();
    Some((ticks, field("read_bytes:"), field("write_bytes:")))
}

fn threads(pid: u32) -> Vec<Thread> {
    let mut threads: Vec<Thread> = fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|task| {
            let dir = task.path();
            let stat = fs::read_to_string(dir.join("stat")).ok()?;
            let state = stat.rsplit_once(')')?.1.split_whitespace().next()?.chars().next()?;
            let name = fs::read_to_string(dir.join("comm")).unwrap_or_default().trim().to_owned();
            let wchan = fs::read_to_string(dir.join("wchan")).unwrap_or_default().trim().to_owned();
            Some(Thread { name, state, wchan: if wchan == "0" { String::new() } else { wchan } })
        })
        .collect();
    threads.sort_by(|a, b| (a.state, &a.name).cmp(&(b.state, &b.name)));
    threads
}

/// The repo's files a process has open, within the repo, but its database's.
fn open_in(pid: u32, repo: &Path) -> Vec<PathBuf> {
    let mut open: Vec<PathBuf> = fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|fd| fs::read_link(fd.path()).ok()?.strip_prefix(repo).ok().map(Path::to_path_buf))
        .filter(|path| !path.to_string_lossy().starts_with("blocks.db"))
        .collect();
    open.sort();
    open.dedup();
    open
}

/// Each process as `/proc` shows it over `over`.
pub fn look(pids: &[u32], repo: &Path, over: Duration) -> BTreeMap<u32, Seen> {
    let repo = fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let before: BTreeMap<u32, (u64, u64, u64)> = pids.iter().filter_map(|&pid| Some((pid, counters(pid)?))).collect();
    std::thread::sleep(over);
    let ms = u64::try_from(over.as_millis()).unwrap_or(u64::MAX).max(1);
    let per_second = |n: u64| n.saturating_mul(1000).checked_div(ms).unwrap_or_default();
    let ticks = rustix::param::clock_ticks_per_second().max(1);
    pids.iter()
        .map(|&pid| {
            let mut seen = Seen { threads: threads(pid), open: open_in(pid, &repo), ..Seen::default() };
            if let (Some(&(t0, r0, w0)), Some((t1, r1, w1))) = (before.get(&pid), counters(pid)) {
                seen.cpu = t1.saturating_sub(t0).saturating_mul(100_000).checked_div(ticks.saturating_mul(ms)).unwrap_or_default();
                seen.read = per_second(r1.saturating_sub(r0));
                seen.written = per_second(w1.saturating_sub(w0));
            }
            (pid, seen)
        })
        .collect()
}

/// Who holds a database's locks, by pid.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Locks {
    /// Whoever's writing to it.
    pub writer: Option<u32>,
    /// Whoever's checkpointing it: copying what's in its WAL into it.
    pub checkpointer: Option<u32>,
    /// Whoever's reading a snapshot of it.
    pub readers: Vec<u32>,
    /// Whoever has it open.
    pub open: Vec<u32>,
}

/// Who holds the locks of the database at `db`, from `/proc/locks`.
pub fn locks(db: &Path) -> Option<Locks> {
    let shm = fs::metadata(PathBuf::from(format!("{}-shm", db.display()))).ok()?;
    Some(locks_in(&fs::read_to_string("/proc/locks").ok()?, shm.dev(), shm.ino()))
}

fn locks_in(table: &str, dev: u64, ino: u64) -> Locks {
    let file = format!("{:02x}:{:02x}:{ino}", rustix::fs::major(dev), rustix::fs::minor(dev));
    let mut locks = Locks::default();
    for line in table.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // A lock waited for is shown under the one held, after `->`
        let ["POSIX", _, _, pid, at, start, end] = fields.get(1..).unwrap_or_default() else {
            continue;
        };
        let (Ok(pid), Ok(start), Ok(end)) = (pid.parse::<u32>(), start.parse::<u64>(), end.parse::<u64>()) else {
            continue;
        };
        if *at != file {
            continue;
        }
        let holds = |byte: u64| (start..=end).contains(&byte);
        if holds(120) {
            locks.writer = Some(pid);
        }
        if holds(121) {
            locks.checkpointer = Some(pid);
        }
        if (123..=127).any(holds) && !locks.readers.contains(&pid) {
            locks.readers.push(pid);
        }
        if holds(128) && !locks.open.contains(&pid) {
            locks.open.push(pid);
        }
    }
    locks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whats_said_is_read_back_as_it_was_said() {
        let doing = now("committing\tsomething");
        waited("noting what a member has");
        waited("noting what a member has");
        let told = parse(&render(&said()));
        drop(doing);
        assert!(told.doing.iter().any(|(_, what)| what == "committing something"), "{told:?}");
        assert!(told.waited.iter().any(|(times, _, what)| *times >= 2 && what == "noting what a member has"), "{told:?}");
        assert!(!parse(&render(&said())).doing.iter().any(|(_, what)| what == "committing something"), "done once dropped");
        assert_eq!([lasting(3_400), lasting(903_000), lasting(7_500_000)], ["3s", "15m 3s", "2h 5m"]);
    }

    #[test]
    fn the_writer_and_readers_are_told_by_the_bytes_they_lock() {
        let table = "\
19: POSIX  ADVISORY  READ 7 fc:02:22565008 128 128
32: POSIX  ADVISORY  READ 9 fc:02:22565008 128 128
40: POSIX  ADVISORY  WRITE 9 fc:02:99 120 120
61: POSIX  ADVISORY  WRITE 7 fc:02:22565008 120 120
61: -> POSIX  ADVISORY  WRITE 9 fc:02:22565008 120 120
62: POSIX  ADVISORY  READ 7 fc:02:22565008 124 124
63: FLOCK  ADVISORY  WRITE 9 fc:02:22565008 0 EOF
";
        let dev = rustix::fs::makedev(0xfc, 2);
        assert_eq!(locks_in(table, dev, 22_565_008), Locks { writer: Some(7), checkpointer: None, readers: vec![7], open: vec![7, 9] });
    }

    /// The test process, as `/proc` shows it: some thread, and a file it
    /// has open under a directory.
    #[test]
    fn a_process_is_seen_as_proc_shows_it() {
        let scratch = crate::testutil::Scratch::new("doing");
        let path = scratch.path().join("held");
        let _held = fs::File::create(&path).expect("create");
        let pid = std::process::id();
        let seen = look(&[pid], scratch.path(), Duration::from_millis(10));
        let seen = seen.get(&pid).expect("seen");
        assert!(!seen.threads.is_empty());
        assert!(seen.open.contains(&PathBuf::from("held")), "{:?}", seen.open);
    }
}
