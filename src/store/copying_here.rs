//! Copying blocks onto another disk here, done by the node on a thread of
//! its own.
//!
//! An audit that finds no member would take another copy of a block
//! settles for one on another of this machine's disks, if that's worth
//! its space (`Catalog::second_for`). Deciding that is the catalog's
//! look at what it knows; making the copy is writing to the volume,
//! which through rclone is a wait on Drive: each folder whose listing
//! rclone no longer holds is listed again first, over half a second, and
//! a block and its claims go to as many folders. Made on the node's loop,
//! those copies held it for 1 to 25 s at a time on miny, while members'
//! wants waited. So the loop only decides, and hands each copy here.
//!
//! What's handed and not yet copied is lost if the node stops, or if more
//! is handed than is waiting room for: the next audit of the block finds
//! it still wants a copy, and hands it again.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use super::{Capacities, Catalog, Error, Result, volume::Label};

/// How many copies may wait to be made: many audits' worth, as each
/// settles for a few.
const WAITING: usize = 4096;

/// How long the thread waits for a copy before looking whether to stop.
const LOOK: Duration = Duration::from_secs(1);

/// How long the catalog waits on another writer, as the node's does.
const WRITER_WAIT: Duration = Duration::from_secs(1);

/// Copies this slow, all told, are said, with how many there were.
const SAID: Duration = Duration::from_secs(1);

/// A block to copy, by multihash, onto the volume with this label.
type Copy = (Vec<u8>, Label);

/// Hands copies to the thread.
#[derive(Clone)]
pub struct Copier(SyncSender<Copy>);

impl std::fmt::Debug for Copier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Copier")
    }
}

/// Any two are alike: which thread makes the copies is no part of what
/// a node's told to weigh.
impl PartialEq for Copier {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Copier {
    /// Hand the thread a copy to make: false if there's no room for it to
    /// wait, or the thread's gone.
    pub fn hand(&self, multihash: Vec<u8>, label: Label) -> bool {
        match self.0.try_send((multihash, label)) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
        }
    }
}

/// A `Copier` whose copies are only had of the receiver, for tests to see
/// what's handed.
#[cfg(test)]
pub fn held() -> (Copier, Receiver<(Vec<u8>, Label)>) {
    let (send, receive) = std::sync::mpsc::sync_channel(WAITING);
    (Copier(send), receive)
}

/// Make the copies handed to the returned `Copier`, on a thread of its own
/// with a catalog of the repo in `repo`, weighing its volumes by
/// `capacities` as the node does, until `stop`.
pub fn run(repo: PathBuf, capacities: Capacities, stop: Arc<AtomicBool>) -> Copier {
    let (send, receive) = std::sync::mpsc::sync_channel(WAITING);
    let spawned = std::thread::Builder::new().name("copying here".into()).spawn(move || copy_handed(&repo, &capacities, &receive, &stop));
    if let Err(e) = spawned {
        eprintln!("copies onto another disk here are made as they're decided, as their thread didn't start: {e}");
    }
    Copier(send)
}

/// The thread: each copy handed, with a catalog opened once one is, and
/// again after one fails, so a catalog gone bad isn't kept.
fn copy_handed(repo: &std::path::Path, capacities: &Capacities, receive: &Receiver<Copy>, stop: &AtomicBool) {
    let mut catalog: Option<Catalog> = None;
    while !stop.load(Ordering::Relaxed) {
        let (multihash, label) = match receive.recv_timeout(LOOK) {
            Ok(copy) => copy,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let began = Instant::now();
        let mut copies = vec![(multihash, label)];
        // What's waiting too, as one
        copies.extend(receive.try_iter());
        let opened = catalog.take().map_or_else(|| open(repo, capacities), Ok);
        let done = opened.and_then(|opened| {
            let made = copies.iter().map(|(multihash, label)| opened.copy_by_label(multihash, *label)).try_fold(0_usize, |made, copied| Ok::<_, Error>(made.saturating_add(usize::from(copied?))));
            catalog = Some(opened);
            made
        });
        match done {
            Ok(made) if began.elapsed() >= SAID => eprintln!("copying {made} of {} blocks onto another disk here took {} ms", copies.len(), began.elapsed().as_millis()),
            Ok(_) => {},
            Err(e) => {
                eprintln!("not copied onto another disk here for now: {e}");
                catalog = None;
            },
        }
    }
}

/// The repo's catalog, weighing its volumes as the node does.
fn open(repo: &std::path::Path, capacities: &Capacities) -> Result<Catalog> {
    let mut catalog = Catalog::open_repo_as_is(repo)?;
    catalog.wait_for_writers(WRITER_WAIT)?;
    let _ = catalog.load_volumes(capacities);
    catalog.measure()?;
    Ok(catalog)
}
