//! Watching a shell: what each command typed in it makes, as it ends.
//!
//! A shell with job control gives each command line a process group of its
//! own, so that's what tells one from the next. What the shell does itself
//! isn't judged: it's one process for all of them, and has read whatever
//! it's ever been told to.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::seen::{self, Making, Seen};
use super::{Event, From, Job, Made, Noted, Settled, Stamp, Watch, settle};

/// How often what's noted is read.
const LOOK: Duration = Duration::from_millis(200);
/// How often what's made is looked at, till it's committed.
const SETTLE: Duration = Duration::from_secs(2);
/// How long what's made is waited for once the shell's ended.
const LAST: Duration = Duration::from_secs(10);
/// The most files read that what's made is listed as from any of: what
/// reads more is building something, and the list would be no help.
const CHOICES: usize = 20;

/// The commands of a shell underway.
#[derive(Debug)]
struct Jobs {
    /// The shell's own process.
    shell: u32,
    underway: BTreeMap<u32, Job>,
    /// Files open to write, by the job each is of.
    files: HashMap<String, u32>,
    /// Those the shell opened, till a command it was for writes to them.
    held: HashMap<String, Event>,
}

impl Jobs {
    fn new(shell: u32) -> Self {
        Self { shell, underway: BTreeMap::new(), files: HashMap::new(), held: HashMap::new() }
    }

    fn add(&mut self, Noted { job, event }: Noted) {
        let shell = self.shell;
        match &event {
            Event::Opened { pid, file, .. } if *pid == shell => {
                self.held.insert(file.clone(), event);
            },
            Event::Opened { file, .. } => {
                self.files.insert(file.clone(), job);
                self.underway.entry(job).or_default().add(event);
            },
            // The shell writing it too, what a command added isn't all of it
            Event::Wrote { pid, file, .. } if *pid == shell => {
                self.held.remove(file);
            },
            Event::Wrote { file, .. } => {
                if let Some(opened) = self.held.remove(file) {
                    self.files.insert(file.clone(), job);
                    self.underway.entry(job).or_default().add(opened);
                }
                if let Some(of) = self.files.get(file) {
                    self.underway.entry(*of).or_default().add(event);
                }
            },
            Event::Closed { file } => {
                self.held.remove(file);
                if let Some(of) = self.files.remove(file) {
                    self.underway.entry(of).or_default().add(event);
                }
            },
            Event::Read { pid, .. } | Event::Emptied { pid, .. } if *pid == shell => {},
            Event::Read { .. } | Event::Emptied { .. } | Event::Moved { .. } => self.underway.entry(job).or_default().add(event),
        }
    }

    /// What's been made by the commands that have ended.
    fn ended(&mut self, is_running: impl Fn(u32) -> bool) -> Vec<Made> {
        let ended: Vec<u32> = self.underway.iter().filter(|(job, it)| !it.is_open() && !is_running(**job)).map(|(job, _)| *job).collect();
        ended.into_iter().filter_map(|job| self.underway.remove(&job)).flat_map(Job::made).collect()
    }
}

fn is_running(job: u32) -> bool {
    let group = i32::try_from(job).ok().and_then(rustix::process::Pid::from_raw);
    group.is_some_and(|group| rustix::process::test_kill_process_group(group) != Err(rustix::io::Errno::SRCH))
}

/// Whether it's among what a program keeps for itself, as `.git/` is.
pub fn is_hidden(path: &Path) -> bool {
    path.iter().any(|name| name.as_encoded_bytes().starts_with(b"."))
}

/// Whether it's worth telling of: from one file, or a few.
fn is_telling(made: &Made) -> bool {
    let is_few = match &made.from {
        From::One(_) => true,
        From::Several(read) => read.len() <= CHOICES,
        From::Itself | From::Nothing | From::Open => false,
    };
    is_few && !is_hidden(&made.path)
}

/// What's been made, till it's committed and so has a block to say it of.
#[derive(Debug, Default)]
struct Waiting(BTreeMap<PathBuf, (Made, Option<Stamp>)>);

impl Waiting {
    fn add(&mut self, made: Made) {
        let stamp = Stamp::at(&made.mount.join(&made.path)).ok();
        // Whatever it was before, it's this now
        self.0.remove(&made.path);
        if stamp.is_some() && is_telling(&made) {
            self.0.insert(made.path.clone(), (made, stamp));
        }
    }

    fn moved(&mut self, from: &Path, to: &Path) {
        for path in super::under(&self.0, from) {
            if let (Some((mut made, stamp)), Some(now)) = (self.0.remove(&path), super::moved(&path, from, to)) {
                made.path.clone_from(&now);
                self.0.insert(now, (made, stamp));
            }
        }
    }

    /// Take what's committed now. An anchor's committed all at once, so
    /// while one file of it waits the rest of it isn't asked after.
    fn settled(&mut self) -> Vec<Making> {
        let mut found = Vec::new();
        let mut behind: BTreeSet<PathBuf> = BTreeSet::new();
        self.0.retain(|path, (made, stamp)| {
            let anchor: PathBuf = path.iter().take(2).collect();
            if behind.contains(&anchor) {
                return true;
            }
            // Changed since by something else, it's not what was made
            if Stamp::at(&made.mount.join(path)).ok() != *stamp {
                return false;
            }
            match settle(made) {
                Settled::Waiting => {
                    behind.insert(anchor);
                    true
                },
                Settled::Made { block, from } => {
                    found.push(Making { path: path.clone(), block, by: made.by.clone(), at: seen::now(), from });
                    false
                },
                Settled::Gone | Settled::Empty | Settled::Copy | Settled::Unknown => false,
            }
        });
        found
    }
}

/// Keep what a shell's commands make, till it's ended and what they made
/// is committed, or has been waited for a while. `commit` asks for that.
pub fn watch(watch: &mut Watch, shell: u32, seen: &mut Seen, ended: &AtomicBool, commit: impl Fn()) -> anyhow::Result<()> {
    let mut jobs = Jobs::new(shell);
    let mut waiting = Waiting::default();
    let mut looked = Instant::now();
    let mut last: Option<Instant> = None;
    loop {
        let is_last = ended.load(Ordering::Relaxed);
        for noted in watch.more()? {
            if let Event::Moved { from, to } = &noted.event {
                waiting.moved(from, to);
                seen.moved(from, to)?;
            }
            jobs.add(noted);
        }
        // A shell with no terminal has no job control, so all it ran is one
        // job, and this process is of its group too
        for made in jobs.ended(|job| !is_last && is_running(job)) {
            waiting.add(made);
        }
        if is_last && last.is_none() && (!waiting.0.is_empty() || jobs.underway.values().any(Job::is_open)) {
            commit();
        }
        if !waiting.0.is_empty() && (is_last || looked.elapsed() >= SETTLE) {
            let makings = waiting.settled();
            if !makings.is_empty() {
                seen.record(&makings)?;
            }
            looked = Instant::now();
        }
        // What's still running goes on unwatched
        if is_last && ((waiting.0.is_empty() && !jobs.underway.values().any(Job::is_open)) || last.get_or_insert_with(Instant::now).elapsed() > LAST) {
            return Ok(());
        }
        std::thread::sleep(LOOK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELL: u32 = 10;

    fn jobs(events: &[(u32, Event)]) -> Vec<(String, String)> {
        let mut jobs = Jobs::new(SHELL);
        for (job, event) in events {
            jobs.add(Noted { job: *job, event: event.clone() });
        }
        jobs.ended(|_| false).into_iter().map(|made| (made.path.display().to_string(), match made.from {
            From::One((path, _)) => path.display().to_string(),
            other => format!("{other:?}"),
        })).collect()
    }

    fn read(pid: u32, path: &str) -> (u32, Event) {
        (pid, Event::Read { pid, path: path.into(), was: super::super::Was::default() })
    }

    fn opened(pid: u32, path: &str) -> (u32, Event) {
        (pid, Event::Opened { pid, path: path.into(), file: path.into(), mount: "/soup".into() })
    }

    fn wrote(pid: u32, path: &str) -> (u32, Event) {
        (pid, Event::Wrote { pid, file: path.into(), name: "x".into() })
    }

    fn closed(path: &str) -> (u32, Event) {
        (0, Event::Closed { file: path.into() })
    }

    #[test]
    fn each_command_of_a_shell_is_judged_by_itself() {
        // One reads and another writes, in two lines: neither's of the other
        let apart = jobs(&[read(20, "a"), opened(21, "b"), wrote(21, "b"), closed("b")]);
        assert_eq!(apart, [("b".into(), "Nothing".into())]);
        // What the shell's read is of no command's
        let each = jobs(&[read(SHELL, "rc"), read(20, "a"), opened(20, "b"), wrote(20, "b"), closed("b")]);
        assert_eq!(each, [("b".into(), "a".into())]);
        // What it opened for a command is the command's
        let held = jobs(&[opened(SHELL, "b"), read(20, "a"), wrote(20, "b"), closed("b")]);
        assert_eq!(held, [("b".into(), "a".into())]);
        // Not what it wrote to itself, before a command or alone
        assert_eq!(jobs(&[opened(SHELL, "b"), wrote(SHELL, "b"), read(20, "a"), wrote(20, "b"), closed("b")]), []);
    }

    #[test]
    fn a_command_is_judged_once_it_s_ended_and_closed_what_it_wrote() {
        let mut jobs = Jobs::new(SHELL);
        for (job, event) in [read(20, "a"), opened(20, "b"), wrote(20, "b")] {
            jobs.add(Noted { job, event });
        }
        assert_eq!(jobs.ended(|_| false).len(), 0, "still open");
        jobs.add(Noted { job: 0, event: closed("b").1 });
        assert_eq!(jobs.ended(|job| job == 20).len(), 0, "still running");
        assert_eq!(jobs.ended(|_| false).len(), 1);
        assert_eq!(jobs.ended(|_| false).len(), 0, "told once");
    }
}
