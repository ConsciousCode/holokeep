//! Catching up with the repo's volumes, done by the node for everyone.
//!
//! A volume gains and loses blocks without the catalog hearing of it, as
//! other nodes write to a shared one. The node catches up with that on a
//! thread of its own, as often as it can without it taking over.
//!
//! A catalog used to catch up only as it was opened, so a node's was
//! caught up with by whatever opened one next: a command, or the
//! standing jobs' thread, which opened one every 2 s. Through rclone that
//! was a look at every shard of a remote volume each time, and on miny it
//! took the thread's whole time and a quarter of the processor.
//!
//! While the thread runs it holds a lock on the repo's `catching-up`
//! file, and a catalog opened meanwhile, by a command, say, leaves
//! catching up to it: what another node wrote is seen a pass later, some
//! seconds at most, not by each command paying for a look of its own.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::Catalog;

/// The least time between catching up, for a repo where it takes none.
const LEAST: Duration = Duration::from_secs(2);

/// How many times as long as catching up took it waits before the next:
/// catching up takes a tenth of the time at most, however slow the
/// volumes, and as often as that allows.
const AFTER: u32 = 9;

/// A catch-up this long is said, with how long it took.
const SAID: Duration = Duration::from_secs(1);

/// The file the node's thread holds a lock on while it runs, in the repo.
const HELD: &str = "catching-up";

/// Whether a node's thread is catching up with the repo in `dir`, by its
/// lock; not if the file can't be opened to say.
pub fn held(dir: &Path) -> bool {
    File::open(dir.join(HELD)).is_ok_and(|file| matches!(file.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

/// The lock saying this thread catches up with the repo in `dir`, if no
/// other holds it.
fn hold(dir: &Path) -> Option<File> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(HELD)).ok()?;
    file.try_lock().is_ok().then_some(file)
}

/// How long to wait after catching up that took `took`.
pub fn wait_after(took: Duration) -> Duration {
    took.saturating_mul(AFTER).max(LEAST)
}

/// Catch up with the repo's volumes, again and again, on a thread of its
/// own with a catalog opened afresh each time, so a volume added since is
/// caught up with too, until `stop`.
pub fn run(repo: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("catching up".into())
        .spawn(move || {
            let mut lock = None;
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                // Another node of the repo's catching up, till it stops
                if lock.is_none() {
                    lock = hold(&repo);
                }
                let caught_up = if lock.is_some() { Catalog::open_repo_as_is(&repo).and_then(|catalog| catalog.catch_up_if_free()) } else { Ok(()) };
                match caught_up {
                    Ok(()) => {},
                    Err(e) => eprintln!("not caught up with the volumes for now: {e}"),
                }
                let took = started.elapsed();
                if took >= SAID {
                    eprintln!("catching up with the volumes took {} ms", took.as_millis());
                }
                let wait = wait_after(took);
                while !stop.load(Ordering::Relaxed) && started.elapsed() < took.saturating_add(wait) {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        })
        .map_err(|e| eprintln!("not catching up with the volumes: {e}"))
        .ok();
}
