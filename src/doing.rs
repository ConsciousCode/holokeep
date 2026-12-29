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
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

/// How long a wait for a lock may be before it's logged, with on whom.
const WAITED: Duration = Duration::from_millis(100);

/// How long a request of the mount's may take before it's counted slow.
///
/// Thousands each a little slow, as a listing's are, are as long a
/// wait as one very slow, and no one of them is logged alone; so they're
/// tallied, and said once a minute (see `tallied`).
pub const SLOW_REQUEST: Duration = Duration::from_millis(50);

/// How often the tally of slow requests is said, if there were any.
const TALLIED: Duration = Duration::from_mins(1);

/// The slow requests since the tally was last said: of each kind, how many
/// and how long in all, and the slowest, with what it was of.
#[derive(Default)]
struct Tally {
    by_kind: BTreeMap<&'static str, (u64, Duration)>,
    slowest: Option<(Duration, &'static str, String)>,
}

impl Tally {
    /// Count a request, if it took long enough to be slow; what it was of
    /// is worked out only if it's the slowest yet.
    fn add(&mut self, kind: &'static str, took: Duration, of: impl FnOnce() -> String) {
        if took < SLOW_REQUEST {
            return;
        }
        let (count, total) = self.by_kind.entry(kind).or_default();
        *count = count.saturating_add(1);
        *total = total.saturating_add(took);
        if self.slowest.as_ref().is_none_or(|(slowest, ..)| took > *slowest) {
            self.slowest = Some((took, kind, of()));
        }
    }

    /// It said as a line, if anything's been counted.
    fn said(self) -> Option<String> {
        if self.by_kind.is_empty() {
            return None;
        }
        let (count, total) = self.by_kind.values().fold((0u64, Duration::ZERO), |(count, total), (n, took)| (count.saturating_add(*n), total.saturating_add(*took)));
        let kinds: Vec<String> = self.by_kind.iter().map(|(kind, (n, took))| format!("{n} {kind} ({} ms)", took.as_millis())).collect();
        let slowest = self.slowest.map(|(took, kind, of)| format!(", the slowest {kind} of {of}, {} ms", took.as_millis())).unwrap_or_default();
        Some(format!("{count} requests of the mount's took over {} ms each, {} ms in all: {}{slowest}", SLOW_REQUEST.as_millis(), total.as_millis(), kinds.join(", ")))
    }
}

static TALLY: Mutex<Option<Tally>> = Mutex::new(None);

/// Count a request of the mount's, if it was slow (see `Tally::add`).
pub fn tally(kind: &'static str, took: Duration, of: impl FnOnce() -> String) {
    if took >= SLOW_REQUEST {
        TALLY.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(Tally::default).add(kind, took, of);
    }
}

/// A task's steps, timed: if it takes long enough to be logged, how long
/// each took is said too, so what to look at next is plain.
pub struct Steps {
    what: &'static str,
    began: Instant,
    last: Instant,
    took: Vec<(&'static str, Duration)>,
}

impl Steps {
    #[must_use]
    pub fn new(what: &'static str) -> Self {
        let now = Instant::now();
        Self { what, began: now, last: now, took: Vec::new() }
    }

    /// A step's done: what it was. One done again, as for each of many
    /// blocks, adds to what it took before.
    pub fn done(&mut self, step: &'static str) {
        let now = Instant::now();
        let took = now.saturating_duration_since(self.last);
        match self.took.iter_mut().find(|(done, _)| *done == step) {
            Some((_, before)) => *before = before.saturating_add(took),
            None => self.took.push((step, took)),
        }
        self.last = now;
    }

    /// It said, if it took long enough: each step that took a tenth of the
    /// whole or more, the slowest first.
    fn said(&self) -> Option<String> {
        let whole = self.last.saturating_duration_since(self.began);
        if whole < SLOW {
            return None;
        }
        let mut took: Vec<_> = self.took.iter().filter(|(_, took)| took.saturating_mul(10) >= whole).collect();
        took.sort_by_key(|(_, took)| std::cmp::Reverse(*took));
        let steps: Vec<String> = took.iter().map(|(step, took)| format!("{step} {} ms", took.as_millis())).collect();
        Some(format!("{}'s steps took {} ms: {}", self.what, whole.as_millis(), steps.join(", ")))
    }
}

impl Drop for Steps {
    fn drop(&mut self) {
        if let Some(said) = self.said() {
            eprintln!("{said}");
        }
    }
}

/// What's been tallied, said as a line and cleared, if anything has.
fn tallied() -> Option<String> {
    let tally = TALLY.lock().unwrap_or_else(PoisonError::into_inner).take();
    tally?.said()
}

/// This thread, as a log line names it.
fn this_thread() -> String {
    std::thread::current().name().unwrap_or("a thread").to_owned()
}

/// What the other processes saying what they're doing in this one's repo
/// last said, which is at most a second old: whoever held a lock for long
/// is still saying so. Empty where this one doesn't say.
fn others_doing() -> String {
    let Some(dir) = REPORTING.get().and_then(|file| file.parent()) else {
        return String::new();
    };
    let me = std::process::id();
    let mut others = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()).filter(|&pid| pid != me) else {
            continue;
        };
        let doing = fs::read_to_string(entry.path()).map(|text| parse(&text).doing).unwrap_or_default();
        let doing: Vec<String> = doing.into_iter().map(|(since, what)| format!("{what} ({})", lasting(now_ms().saturating_sub(since)))).collect();
        others.push(format!("pid {pid}: {}", if doing.is_empty() { "nothing said".to_owned() } else { doing.join(", ") }));
    }
    others.join("; ")
}

/// How long `SQLite` sleeps before each look at a lock that's held, as its
/// own `busy_timeout` does: soon at first, then every 100 ms.
const LOOKS: [u64; 12] = [1, 2, 5, 10, 15, 20, 25, 25, 25, 50, 50, 100];

/// A busy handler for a database at `db`, waiting as `busy_timeout` would.
///
/// It waits as long as `wait` says (ms), which may change. A wait that's gone on
/// 100 ms is said while it's still waited on, with who holds the write
/// lock, from `/proc/locks`, and what it says it's doing; one given up on
/// is said too.
pub fn waiting(wait: std::sync::Arc<std::sync::atomic::AtomicU64>, db: Option<PathBuf>) -> impl FnMut(i32) -> bool + Send + 'static {
    let mut since = Instant::now();
    move |tries| {
        if tries == 0 {
            since = Instant::now();
        }
        let waited = since.elapsed();
        let limit = Duration::from_millis(wait.load(std::sync::atomic::Ordering::Relaxed));
        if waited >= limit {
            if waited >= WAITED {
                eprintln!("{} gave up on the database after {} ms", this_thread(), waited.as_millis());
            }
            return false;
        }
        let look = LOOKS.get(usize::try_from(tries).unwrap_or(usize::MAX)).or(LOOKS.last()).copied().unwrap_or(100);
        let look = Duration::from_millis(look).min(limit.saturating_sub(waited));
        if waited < WAITED && waited.saturating_add(look) >= WAITED {
            eprintln!("{} has waited {} ms for the database, {}", this_thread(), waited.saturating_add(look).as_millis(), held_by(db.as_deref()));
        }
        std::thread::sleep(look);
        true
    }
}

/// Who holds the write lock of the database at `db`, and what it says
/// it's doing, as a log line says it.
fn held_by(db: Option<&Path>) -> String {
    let Some(writer) = db.and_then(locks).and_then(|locks| locks.writer) else {
        return "held by no one it can tell".to_owned();
    };
    let me = if writer == std::process::id() { " (this process)" } else { "" };
    let name = fs::read_to_string(format!("/proc/{writer}/comm")).map_or_else(|_| "a process now gone".to_owned(), |name| name.trim().to_owned());
    let doing = db.and_then(Path::parent).map(|repo| repo.join(DIR).join(writer.to_string())).and_then(|file| fs::read_to_string(file).ok()).map(|text| parse(&text).doing).unwrap_or_default();
    let doing: Vec<String> = doing.into_iter().map(|(since, what)| format!("{what} ({})", lasting(now_ms().saturating_sub(since)))).collect();
    let doing = if doing.is_empty() { String::new() } else { format!(", doing: {}", doing.join(", ")) };
    format!("held by {name} (pid {writer}){me}{doing}")
}

/// Say, if it was long, how long this thread waited for the database's
/// write lock from `since`, and what the others were doing: which of them
/// held it is in `/proc/locks` only while they do.
pub fn waited_for_database(since: Instant) {
    let waited = since.elapsed();
    if waited < WAITED {
        return;
    }
    let others = others_doing();
    let others = if others.is_empty() { String::new() } else { format!(", the others doing: {others}") };
    eprintln!("{} waited {} ms for the database's write lock{others}", this_thread(), waited.as_millis());
}

/// What a wait for a lock says, if it was long: who waited, how long, for
/// what, and who held it and for how long by the time the wait began.
fn wait_said(who: &str, waited: Duration, lock: &str, held: Option<(String, Duration)>) -> Option<String> {
    (waited >= WAITED).then(|| {
        let by = held.map_or_else(String::new, |(holder, held)| format!(", held by {holder} for {} ms by then", held.as_millis()));
        format!("{who} waited {} ms for {lock}{by}", waited.as_millis())
    })
}

/// A lock that says when it's waited for long, and who held it, and when
/// it's held long: so what holds what up shows in the log.
pub struct Gate {
    name: &'static str,
    lock: Mutex<()>,
    /// Who holds it, and since when.
    holder: Mutex<Option<(String, Instant)>>,
}

/// A gate passed, till it's dropped.
#[must_use = "a gate's held only while this is"]
pub struct Passing<'a> {
    gate: &'a Gate,
    _guard: MutexGuard<'a, ()>,
    since: Instant,
}

impl Gate {
    pub const fn new(name: &'static str) -> Self {
        Self { name, lock: Mutex::new(()), holder: Mutex::new(None) }
    }

    fn holder(&self) -> MutexGuard<'_, Option<(String, Instant)>> {
        self.holder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hold it, if it's free.
    pub fn try_pass(&self) -> Option<Passing<'_>> {
        let guard = match self.lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(self.held(guard))
    }

    fn held<'a>(&'a self, guard: MutexGuard<'a, ()>) -> Passing<'a> {
        let since = Instant::now();
        *self.holder() = Some((this_thread(), since));
        Passing { gate: self, _guard: guard, since }
    }

    /// Wait for it, and hold it.
    pub fn pass(&self) -> Passing<'_> {
        let guard = match self.lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let since = Instant::now();
                let held = self.holder().clone();
                let guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
                let held = held.map(|(who, from)| (who, since.saturating_duration_since(from)));
                if let Some(said) = wait_said(&this_thread(), since.elapsed(), self.name, held) {
                    eprintln!("{said}");
                }
                guard
            },
        };
        self.held(guard)
    }
}

impl Drop for Passing<'_> {
    fn drop(&mut self) {
        *self.gate.holder() = None;
        let held = self.since.elapsed();
        if held >= SLOW {
            eprintln!("{} held {} {} ms", this_thread(), self.gate.name, held.as_millis());
        }
    }
}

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
        let mut last_tally = Instant::now();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if last_tally.elapsed() >= TALLIED {
                last_tally = Instant::now();
                if let Some(line) = tallied() {
                    eprintln!("{line}");
                }
            }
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
    fn a_busy_database_is_waited_for_as_long_as_said() {
        let wait = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(30));
        let mut handler = waiting(std::sync::Arc::clone(&wait), None);
        let since = Instant::now();
        let mut tries = 0;
        while handler(tries) {
            tries = tries.saturating_add(1);
        }
        let waited = since.elapsed();
        assert!(waited >= Duration::from_millis(30) && waited < Duration::from_millis(200), "{waited:?}");
        // As long as it says now, from the first try of the next wait
        wait.store(0, std::sync::atomic::Ordering::Relaxed);
        assert!(!handler(0));
    }

    /// Slow requests are counted by kind, the slowest said with what it
    /// was of, and quick ones aren't.
    #[test]
    fn slow_requests_are_tallied() {
        let mut tally = Tally::default();
        tally.add("lookup", Duration::from_millis(10), || "quick".to_owned());
        assert_eq!(std::mem::take(&mut tally).said(), None, "nothing slow");
        tally.add("lookup", Duration::from_millis(60), || "a".to_owned());
        tally.add("lookup", Duration::from_millis(70), || "b".to_owned());
        tally.add("opendir", Duration::from_millis(200), || "out".to_owned());
        tally.add("lookup", Duration::from_millis(90), || "c".to_owned());
        assert_eq!(
            tally.said().as_deref(),
            Some("4 requests of the mount's took over 50 ms each, 420 ms in all: 3 lookup (220 ms), 1 opendir (200 ms), the slowest opendir of out, 200 ms"),
        );
    }

    /// A slow task's steps are said, those that mattered, the slowest first;
    /// a quick one's aren't.
    #[test]
    fn a_slow_tasks_steps_are_said() {
        let mut steps = Steps::new("trimming");
        steps.done("quick");
        assert_eq!(steps.said(), None);
        let start = steps.began;
        steps.took = vec![("measuring", Duration::from_millis(300)), ("a little", Duration::from_millis(50)), ("walking", Duration::from_millis(900))];
        steps.last = start.checked_add(Duration::from_millis(1250)).expect("later");
        assert_eq!(steps.said().as_deref(), Some("trimming's steps took 1250 ms: walking 900 ms, measuring 300 ms"));
        steps.last = start;
        // A step done again adds to it
        steps.took.clear();
        steps.done("writing");
        steps.done("writing");
        assert_eq!(steps.took.len(), 1);
    }

    #[test]
    fn a_gate_says_who_held_it_up() {
        let gate = Gate::new("the test's lock");
        let passing = gate.pass();
        assert!(gate.try_pass().is_none());
        assert_eq!(gate.holder().as_ref().map(|(who, _)| who.clone()), Some(this_thread()));
        drop(passing);
        assert!(gate.holder().is_none());
        assert!(gate.try_pass().is_some());
        assert_eq!(wait_said("fuser-3", Duration::from_millis(99), "the lock", None), None);
        assert_eq!(
            wait_said("fuser-3", Duration::from_millis(450), "the mount's write lock", Some(("committer".into(), Duration::from_secs(2)))).as_deref(),
            Some("fuser-3 waited 450 ms for the mount's write lock, held by committer for 2000 ms by then"),
        );
    }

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
