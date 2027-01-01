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

use std::path::PathBuf;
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
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                match Catalog::open_repo_as_is(&repo).and_then(|catalog| catalog.catch_up_if_free()) {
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
