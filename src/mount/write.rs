//! Writing to anchors: their overlays, and committing them.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::fs::FileExt as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use fuser::{Errno, FileAttr};

use crate::cid::CidRef as _;
use crate::export::{self, Kind};
use crate::model::Link;
use crate::store::overlay::{CHUNK, Partial};
use crate::store::{Catalog, Mount};

use super::{At, Inode, Inodes, Soup, errno, in_soup, store_errno, to_anchor};

/// How long an anchor's left quiet, nothing of it open to write, before
/// what's been written is committed: long enough for an editor's save,
/// which writes, renames and removes in a burst, to be one.
const QUIET: Duration = Duration::from_secs(1);

/// How often the committer looks.
const TICK: Duration = Duration::from_millis(250);

/// How many times a commit fetches what it found missing and tries
/// again, before it's left to the next tick: a level of a deep tree each.
const FETCH_ROUNDS: usize = 64;

/// How many chunks of partial files are filled each tick, in the
/// background: what's read and written is filled as it is.
const FILLS: usize = 8;

/// How long what's committed is folded out of a work directory at a time,
/// holding the lock on changes, before writing's let go on (see
/// `Committer::fold`).
const FOLDING: Duration = Duration::from_millis(50);

/// Whether what's committed is folded out of work directories, unless a
/// test says otherwise: only in tests, till it's found what dropped six of
/// the wiki's pages from the first commit after a mount that folds started
/// (2026-12-06).
const FOLDS: bool = cfg!(test);

/// The most a copy that isn't of a whole file the soup has copies at once
/// (see `Soup::copy_range`).
const COPY_STEP: u64 = 8 << 20;

/// A file open: in an anchor's work directory, and whether it's open to
/// write.
pub struct Handle {
    file: Arc<File>,
    /// The anchor it's of, or none for a loose file.
    anchor: Option<Link>,
    /// Its path within the anchor, wherever it's since been moved. A file
    /// replaced or removed is of no anchor any more, and has no path.
    rel: PathBuf,
    writable: bool,
    /// Whether it's been written to since it was last synced or opened.
    unsynced: bool,
    /// What's left to copy of a partial file replaced or removed, which
    /// only those who have it open can reach.
    orphan: Option<SharedPartial>,
    /// The block its path was made to name by copying it whole (see
    /// `Soup::copy_range`): what's open is then an empty file of no path,
    /// till the path has a file in the work directory again.
    linked: Option<Link>,
}

/// What's needed of an open file to use it.
struct Opened {
    file: Arc<File>,
    anchor: Option<Link>,
    rel: PathBuf,
    writable: bool,
    orphan: Option<SharedPartial>,
    linked: Option<Link>,
}

impl Opened {
    /// Whether it's still where this says, so what was done by that holds.
    fn is_at(&self, now: &Self) -> bool {
        self.anchor == now.anchor && self.rel == now.rel && self.orphan.is_some() == now.orphan.is_some()
    }
}

impl Handle {
    /// Written to: the anchor it's of, if that makes it unsynced.
    fn written(&mut self) -> Option<&Link> {
        let was = std::mem::replace(&mut self.unsynced, true);
        self.anchor.as_ref().filter(|_| !was)
    }

    /// Synced, or closed: the anchor it's of, if it was unsynced.
    fn settled(&mut self) -> Option<&Link> {
        let was = std::mem::replace(&mut self.unsynced, false);
        self.anchor.as_ref().filter(|_| was)
    }
}

/// Copies files of overlays from what their anchors had as they're read
/// and written, and the rest in the background, so a big file opened to
/// write needn't be copied before it can be.
pub struct Filler {
    work: Option<PathBuf>,
    /// Each file's locked by itself while it's filled, which may mean
    /// fetching it, or waiting for the database, so that isn't what anything
    /// else waits for.
    partials: Mutex<Partials>,
}

/// Partial files, by the anchor they're of and their paths.
type Partials = HashMap<(Vec<u8>, PathBuf), SharedPartial>;

/// A partial file, locked by itself.
type SharedPartial = Arc<Mutex<Partial>>;

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Filler {
    /// Filling files in work directories under `work`, from catalogs which
    /// fetch what isn't here.
    pub fn new(work: Option<PathBuf>) -> Self {
        Self { work, partials: Mutex::new(HashMap::new()) }
    }

    fn partials(&self) -> std::sync::MutexGuard<'_, Partials> {
        locked(&self.partials)
    }

    /// Take up where a mount before left off. A file that was never made
    /// was never written to, so there's nothing to fill.
    pub(super) fn load(&self, catalog: &Catalog) {
        for partial in catalog.partials().unwrap_or_default() {
            let made = self.work.as_ref().is_none_or(|work| fs::symlink_metadata(super::work_path(work, &partial.anchor, &partial.path)).is_ok());
            if !made {
                if let Err(e) = catalog.remove_partial(&partial.anchor, &partial.path) {
                    eprintln!("{} of {} was never made, but is still said to be: {e}", partial.path.display(), partial.anchor);
                }
                continue;
            }
            self.partials().insert((partial.anchor.to_bytes(), partial.path.clone()), Arc::new(Mutex::new(partial)));
        }
    }

    /// A file to fill as it's read and written, which `make` makes. It's
    /// known to be partial before it's there: read in between, what the
    /// anchor had's read, and read after, it's filled first, not read full
    /// of holes.
    fn add(&self, catalog: &Catalog, partial: Partial, make: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let key = (partial.anchor.to_bytes(), partial.path.clone());
        let (anchor, path) = (partial.anchor.clone(), partial.path.clone());
        let shared = Arc::new(Mutex::new(partial));
        let held = locked(&shared);
        self.partials().insert(key.clone(), Arc::clone(&shared));
        let done = catalog.set_partial(&held).map_err(io::Error::other).and_then(|()| make());
        if done.is_err() {
            self.partials().remove(&key);
            let _ = catalog.remove_partial(&anchor, &path);
        }
        drop(held);
        done
    }

    /// Fill the chunks a range of a file is in, if it's partial, so it can
    /// be read or written. Chunks that `writing` will wholly overwrite are
    /// only marked filled.
    pub fn fill(&self, catalog: &Catalog, anchor: &Link, rel: &Path, offset: u64, size: usize, writing: Option<(u64, u64)>) -> io::Result<()> {
        let key = (anchor.to_bytes(), rel.to_path_buf());
        loop {
            let Some(shared) = self.partials().get(&key).cloned() else {
                return Ok(());
            };
            let mut partial = locked(&shared);
            // While waiting for it, it may have gone, or been replaced by
            // what was moved there
            if !self.partials().get(&key).is_some_and(|now| Arc::ptr_eq(now, &shared)) {
                continue;
            }
            let chunks: Vec<u64> = partial.unfilled(offset, u64::try_from(size).unwrap_or(u64::MAX)).collect();
            for chunk in chunks {
                self.fill_chunk(catalog, &mut partial, chunk, writing)?;
            }
            if partial.next_unfilled().is_none() {
                catalog.remove_partial(anchor, rel).map_err(io::Error::other)?;
                self.partials().remove(&key);
            }
            drop(partial);
            return Ok(());
        }
    }

    /// Fill one chunk of a partial file from what it's copied from, then
    /// mark it, before anything's written to it.
    fn fill_chunk(&self, catalog: &Catalog, partial: &mut Partial, chunk: u64, writing: Option<(u64, u64)>) -> io::Result<()> {
        let path = self.work.as_ref().map(|work| super::work_path(work, &partial.anchor, &partial.path));
        Self::copy_chunk(catalog, partial, chunk, writing, || {
            File::options().write(true).open(path.ok_or_else(|| io::Error::other("not writable"))?)
        })?;
        catalog.set_partial(partial).map_err(io::Error::other)
    }

    /// Copy one chunk into the file from what it's copied from, unless
    /// `writing` will wholly overwrite it, and mark it.
    fn copy_chunk(catalog: &Catalog, partial: &mut Partial, chunk: u64, writing: Option<(u64, u64)>, file: impl FnOnce() -> io::Result<File>) -> io::Result<()> {
        let start = chunk.saturating_mul(CHUNK);
        let end = start.saturating_add(CHUNK).min(partial.len);
        let overwritten = writing.is_some_and(|(at, len)| at <= start && at.saturating_add(len) >= end);
        if !overwritten {
            let data = export::read_at(catalog, &partial.base, start, usize::try_from(end.saturating_sub(start)).unwrap_or(usize::MAX))?;
            file()?.write_all_at(&data, start)?;
        }
        partial.fill(chunk);
        Ok(())
    }

    /// As `fill`, for a file replaced or removed: it's at no path now, and
    /// nothing's kept of how far it's got, since it won't outlive the mount.
    fn fill_orphan(catalog: &Catalog, orphan: &SharedPartial, file: &File, offset: u64, size: usize, writing: Option<(u64, u64)>) -> io::Result<()> {
        let mut partial = locked(orphan);
        let chunks: Vec<u64> = partial.unfilled(offset, u64::try_from(size).unwrap_or(u64::MAX)).collect();
        for chunk in chunks {
            Self::copy_chunk(catalog, &mut partial, chunk, writing, || file.try_clone())?;
        }
        drop(partial);
        Ok(())
    }

    /// Fill some of whatever's partial, a chunk at a time, leaving what's
    /// being filled already. Returns whether there was any.
    fn step(&self, catalog: &Catalog, chunks: usize) -> bool {
        for _ in 0..chunks {
            let shared: Vec<SharedPartial> = self.partials().values().cloned().collect();
            let next = shared.iter().find_map(|partial| {
                let partial = partial.try_lock().ok()?;
                partial.next_unfilled().map(|chunk| (partial.anchor.clone(), partial.path.clone(), chunk))
            });
            let Some((anchor, rel, chunk)) = next else {
                return !shared.is_empty();
            };
            let offset = chunk.saturating_mul(CHUNK);
            if let Err(e) = self.fill(catalog, &anchor, &rel, offset, 1, None) {
                eprintln!("couldn't copy {} of {anchor} yet: {e}", rel.display());
                return true;
            }
        }
        true
    }

    /// Fill everything partial of an anchor, as it's to be committed.
    fn complete(&self, catalog: &Catalog, anchor: &Link) -> io::Result<()> {
        let bytes = anchor.to_bytes();
        let shared: Vec<SharedPartial> = self.partials().iter().filter(|((of, _), _)| *of == bytes).map(|(_, partial)| Arc::clone(partial)).collect();
        for partial in shared {
            let (rel, len) = {
                let partial = locked(&partial);
                (partial.path.clone(), partial.len)
            };
            self.fill(catalog, anchor, &rel, 0, usize::try_from(len).unwrap_or(usize::MAX), None)?;
        }
        Ok(())
    }

    /// A partial file cut short: what's past `len` isn't wanted, but the
    /// chunk `len` is in is filled first, keeping what's before it.
    fn cut(&self, catalog: &Catalog, anchor: &Link, rel: &Path, len: u64) -> io::Result<()> {
        self.fill(catalog, anchor, rel, len, 1, None)?;
        let key = (anchor.to_bytes(), rel.to_path_buf());
        let Some(shared) = self.partials().get(&key).cloned() else {
            return Ok(());
        };
        let mut partial = locked(&shared);
        partial.cut(len);
        if partial.next_unfilled().is_none() {
            catalog.remove_partial(anchor, rel).map_err(io::Error::other)?;
            self.partials().remove(&key);
        } else {
            catalog.set_partial(&partial).map_err(io::Error::other)?;
        }
        drop(partial);
        Ok(())
    }

    /// Partial files at a path and under it renamed, or gone, with what
    /// `swap` does as the files move, what's going and coming held till it
    /// has, so nothing's filled from the wrong place. What was at `to` is
    /// forgotten, and with it nothing to fill.
    ///
    /// `retarget` is told what's forgotten, and to follow the rest, in the
    /// one moment the files are found where they've moved to: so whoever has
    /// looked for a file at where it was, not finding it, will find it's
    /// moved if it looks again. See `Soup::read_handle`.
    fn moving(&self, catalog: &Catalog, anchor: &Link, from: &Path, to: Option<&Path>, retarget: impl FnOnce(&[(PathBuf, SharedPartial)]), swap: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let bytes = anchor.to_bytes();
        let shared = {
            let partials = self.partials();
            let mut shared: Vec<_> = partials.iter()
                .filter(|((at, rel), _)| *at == bytes && (rel.starts_with(from) || to.is_some_and(|to| rel.starts_with(to))))
                .map(|(key, partial)| (key.clone(), Arc::clone(partial)))
                .collect();
            drop(partials);
            shared.sort_by(|(a, _), (b, _)| a.cmp(b));
            shared
        };
        let mut held: Vec<_> = shared.iter().map(|(key, partial)| (key, partial, locked(partial))).collect();
        let mut moved = Vec::new();
        let mut orphans = Vec::new();
        for (_, shared, partial) in &mut held {
            catalog.remove_partial(anchor, &partial.path).map_err(io::Error::other)?;
            let rest = to.and_then(|to| Some((to, partial.path.strip_prefix(from).ok()?.to_path_buf())));
            let Some((to, rest)) = rest else {
                orphans.push((partial.path.clone(), Arc::clone(shared)));
                continue;
            };
            partial.path = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            catalog.set_partial(partial).map_err(io::Error::other)?;
            moved.push(((bytes.clone(), partial.path.clone()), Arc::clone(shared)));
        }
        let mut partials = self.partials();
        for (key, _, _) in &held {
            partials.remove(*key);
        }
        partials.extend(moved);
        retarget(&orphans);
        drop(partials);
        let swapped = swap();
        drop(held);
        swapped
    }
}

/// How long an anchor's commits take to fade from its count of them, to
/// about a third.
const FADES: Duration = Duration::from_hours(2);

/// What an anchor's count of commits, cubed, is times, to be how long it
/// waits between them: some few go at once, 8 s is kept after ten, a
/// minute after twenty. One that's never quiet settles where it's
/// committed as fast as its commits fade, every four minutes.
const WAIT: Duration = Duration::from_millis(8);

/// How much of that wait being quiet is enough instead: what's left alone
/// for a little of it is likely done with.
const ENOUGH: u32 = 60;

/// The waits at which an anchor's said to be committed less often, and to
/// be no longer.
const SLOW: Duration = Duration::from_mins(1);
const PROMPT: Duration = Duration::from_secs(10);

/// How many ticks apart to look for what's been set elsewhere, when nothing's
/// been written here: a second or so.
const RECONCILE: u32 = 4;

/// What a work directory's called once it's being let go of, whatever it was.
const DROPPED: &str = ".dropped-";

/// What's kept of a work directory being let go of is called, as it's moved
/// aside: what the rules skip.
const KEPT: &str = ".kept-";

/// Move what's at `kept` to `to`, and what's under it to where nothing is
/// under `to`, leaving what would replace something, and `kept` once empty.
fn put_back(kept: &Path, to: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(kept) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    match fs::symlink_metadata(to) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return fs::rename(kept, to),
        Err(e) => return Err(e),
        Ok(there) if !(there.is_dir() && meta.is_dir()) => return Ok(()),
        Ok(_) => {},
    }
    for entry in fs::read_dir(kept)? {
        let name = entry?.file_name();
        put_back(&kept.join(&name), &to.join(&name))?;
    }
    match fs::remove_dir(kept) {
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        done => done,
    }
}

/// Remove what's left of a work directory being let go of, if there's any.
fn discard(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// How long what's written to an anchor without its ever being quiet waits
/// at least, before it's committed anyway.
const STALE: Duration = Duration::from_secs(5);

/// What's known of an anchor written to.
struct Written {
    anchor: Link,
    /// Since when, and when last, if it's written to and not committed.
    dirty: Option<(Instant, Instant)>,
    /// How many of its files are open and written to since they were
    /// synced: what's in them may be halfway through being written. An
    /// application syncs what it's written once it's whole, as a database
    /// does after each transaction; a file closed is whole.
    unsynced: usize,
    /// How many of its files are open to write, whether they've been or not:
    /// what's in the work directory can't be let go of under them.
    open: usize,
    /// How many times it's been written to, ever, to tell whether it was
    /// as it was committed.
    changes: u64,
    /// How many times it had been written to as of what it was last
    /// committed as: all of it, if that's `changes`.
    settled: u64,
    /// How many commits it's had, each fading ([`FADES`]), as of the last.
    recent: f64,
    /// Whether it was last said to be committed less often.
    slow: bool,
    /// The least time between its commits, as the rules say of where it's
    /// mounted.
    floor: Duration,
    /// When it was last committed.
    committed: Option<Instant>,
}

impl Written {
    const fn new(anchor: Link) -> Self {
        Self { anchor, dirty: None, unsynced: 0, open: 0, changes: 0, settled: 0, recent: 0.0, slow: false, floor: Duration::ZERO, committed: None }
    }

    /// How many commits it's had as of `now`, each counting for less as it's
    /// longer ago.
    fn recent(&self, now: Instant) -> f64 {
        self.committed.map_or(0.0, |at| self.recent * (-now.saturating_duration_since(at).div_duration_f64(FADES)).exp())
    }

    /// How long its commits are kept apart as of `now`: longer the more it's
    /// had, and shorter the longer since.
    fn wait(&self, now: Instant) -> Duration {
        Duration::try_from_secs_f64(WAIT.as_secs_f64() * self.recent(now).powi(3)).unwrap_or(Duration::MAX)
    }

    /// Whether what's written is due to be committed, at `now`: written
    /// to and whole (no file of it open and written to since synced), no
    /// sooner than the rules say, and either quiet for a moment once its
    /// wait since it was last committed is over, or quiet for a part of
    /// that wait, or written to for all of it without being either.
    fn due(&self, now: Instant) -> bool {
        let Some((since, last)) = self.dirty else {
            return false;
        };
        let wait = self.wait(now);
        let apart = self.committed.map_or(Duration::MAX, |at| now.saturating_duration_since(at));
        let quiet = now.saturating_duration_since(last);
        let settled = quiet >= QUIET && (apart >= wait || quiet >= wait.checked_div(ENOUGH).unwrap_or(wait));
        let stale = now.saturating_duration_since(since) >= wait.max(self.floor).max(STALE);
        self.unsynced == 0 && apart >= self.floor && (settled || stale)
    }

    /// Committed at `now`.
    fn committed(&mut self, now: Instant) {
        self.recent = self.recent(now) + 1.0;
        self.committed = Some(now);
    }

    /// Whether it's committed less often now, if that's other than was said.
    fn slowed(&mut self, now: Instant) -> Option<bool> {
        let wait = self.wait(now);
        let slow = wait >= SLOW || self.slow && wait > PROMPT;
        (std::mem::replace(&mut self.slow, slow) != slow).then_some(slow)
    }
}

/// Commits anchors once what's written to them settles, and is whole.
pub struct Committer {
    open: Arc<dyn Fn() -> crate::store::Result<Catalog> + Send + Sync>,
    filler: Arc<Filler>,
    written: Mutex<HashMap<Vec<u8>, Written>>,
    /// Paths in work directories, and what's under them, known not to be
    /// imported in place since last committed, so needn't be kept before
    /// they're changed.
    fresh: Mutex<std::collections::HashSet<PathBuf>>,
    /// Parts of files written over, each to be kept as a delta on the
    /// part written over it: (older, newer).
    revisions: Mutex<Vec<(Link, Link)>>,
    /// Files open to write, by inode, which a rename leaves as it is, with
    /// how many handles have each: what's not to be folded out from under
    /// them.
    writers: Mutex<HashMap<u64, usize>>,
    /// Held by whatever changes anything, so changes happen one at a time,
    /// and so a commit can tell one isn't underway: nothing changes between
    /// its seeing nothing has, and what it's committed being known to have
    /// been imported in place. What only reads goes on beside it. Logs
    /// who held it up for long.
    writing: crate::doing::Gate,
    stop: AtomicBool,
    /// Asked to commit what's whole now, whatever its pace (`COMMIT_NOW`).
    asked: AtomicBool,
    /// Whether it folds (`FOLDS`), which a test can turn off, to be a
    /// mount from before folding.
    folds: AtomicBool,
}

impl Committer {
    pub fn new(open: Arc<dyn Fn() -> crate::store::Result<Catalog> + Send + Sync>, filler: Arc<Filler>) -> Self {
        Self { open, filler, written: Mutex::new(HashMap::new()), fresh: Mutex::new(std::collections::HashSet::new()), revisions: Mutex::new(Vec::new()), writers: Mutex::new(HashMap::new()), writing: crate::doing::Gate::new("the mount's write lock"), stop: AtomicBool::new(false), asked: AtomicBool::new(false), folds: AtomicBool::new(FOLDS) }
    }

    pub(super) fn writing(&self) -> crate::doing::Passing<'_> {
        self.writing.pass()
    }

    /// Fold, or not, as a mount from before folding didn't.
    #[cfg(test)]
    pub(super) fn set_folds(&self, folds: bool) {
        self.folds.store(folds, Ordering::Relaxed);
    }

    fn revisions(&self) -> std::sync::MutexGuard<'_, Vec<(Link, Link)>> {
        self.revisions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep each older part of a file as a delta on the newer one written
    /// over it, where they're kept so it can be. Best done off the thread
    /// writing, since it reads and encodes each.
    fn revise(&self, catalog: &Catalog) {
        let revisions = std::mem::take(&mut *self.revisions());
        for (older, newer) in revisions {
            if let Err(e) = catalog.revise(&older, &newer) {
                eprintln!("{older} is kept whole, not as a delta on {newer}: {e}");
            }
        }
    }

    fn fresh(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<PathBuf>> {
        self.fresh.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A work directory imported in place, as committed: what's in it
    /// must be kept before it's changed.
    fn imported(&self, dir: &Path) {
        self.fresh().retain(|path| !path.starts_with(dir));
    }

    /// What's at `from` moved to `to`, replacing what was there: it's
    /// still kept already if it was, and what it replaced is no concern.
    fn moved(&self, from: &Path, to: &Path) {
        let mut fresh = self.fresh();
        fresh.retain(|path| !path.starts_with(to));
        let was = fresh.iter().any(|path| from.starts_with(path));
        let under: Vec<PathBuf> = fresh.iter().filter(|path| path.starts_with(from) && path.as_path() != from).cloned().collect();
        for path in under {
            fresh.remove(&path);
            if let Ok(rest) = path.strip_prefix(from) {
                fresh.insert(to.join(rest));
            }
        }
        if was {
            fresh.insert(to.to_path_buf());
        }
    }

    fn written(&self) -> std::sync::MutexGuard<'_, HashMap<Vec<u8>, Written>> {
        self.written.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What's known of an anchor, changed by `change`.
    fn of<T>(&self, anchor: &Link, change: impl FnOnce(&mut Written) -> T) -> T {
        let mut written = self.written();
        let it = written.entry(anchor.to_bytes()).or_insert_with(|| Written::new(anchor.clone()));
        let changed = change(it);
        drop(written);
        changed
    }

    /// Note an anchor's been written to.
    fn touched(&self, anchor: &Link) {
        let now = Instant::now();
        self.of(anchor, |it| {
            it.dirty = Some((it.dirty.map_or(now, |(since, _)| since), now));
            it.changes = it.changes.wrapping_add(1);
        });
    }

    /// Note an open file of an anchor's been written to since it was
    /// synced, if `unsynced`, or that one such has been synced or closed.
    fn unsynced(&self, anchor: &Link, unsynced: bool) {
        self.of(anchor, |it| it.unsynced = if unsynced { it.unsynced.saturating_add(1) } else { it.unsynced.saturating_sub(1) });
    }

    /// Note a file of an anchor's been opened to write, or one's closed.
    fn opened(&self, anchor: &Link, opened: bool) {
        self.of(anchor, |it| it.open = if opened { it.open.saturating_add(1) } else { it.open.saturating_sub(1) });
    }

    /// Note a file, by inode, opened to write, or closed.
    fn writer(&self, ino: u64, opened: bool) {
        let mut writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let count = writers.entry(ino).or_default();
        *count = if opened { count.saturating_add(1) } else { count.saturating_sub(1) };
        if *count == 0 {
            writers.remove(&ino);
        }
    }

    /// Whether a file, by inode, is open to write.
    fn is_written(&self, ino: u64) -> bool {
        self.writers.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&ino)
    }

    /// The least time between an anchor's commits, as the rules say.
    pub(super) fn floor(&self, anchor: &Link, floor: Duration) {
        self.of(anchor, |it| it.floor = floor);
    }

    /// Whether all that's been written to an anchor is committed, and
    /// nothing of it is open to write.
    pub(super) fn is_settled(&self, anchor: &Link) -> bool {
        self.written().get(&anchor.to_bytes()).is_none_or(|it| it.settled == it.changes && it.open == 0)
    }

    /// How many times an anchor's been written to.
    fn changes(&self, anchor: &Link) -> u64 {
        self.of(anchor, |it| it.changes)
    }

    /// The anchors due to be committed, no longer dirty, with how many
    /// times each had been written to: every one written to if `all`, and
    /// every one that's whole if asked.
    fn due(&self, all: bool, now: Instant) -> Vec<(Link, u64)> {
        let asked = self.asked.load(Ordering::Relaxed);
        let mut written = self.written();
        let mut due = Vec::new();
        for it in written.values_mut() {
            if it.dirty.is_some() && (all || (asked && it.unsynced == 0) || it.due(now)) {
                it.dirty = None;
                due.push((it.anchor.clone(), it.changes));
            }
        }
        drop(written);
        due
    }

    /// Commit what's due, with a catalog opened on this thread: import
    /// each anchor's overlay and set it, unless it's written to as it's
    /// imported. What fails is tried again later.
    pub fn commit(&self, catalog: &mut Catalog, all: bool) {
        self.commit_as_of(catalog, all, Instant::now());
    }

    /// Commit what's whole now, whatever its pace or how lately it was
    /// written to, as asked (`COMMIT_NOW`): what's open and written to
    /// since it was synced waits, as it may not be whole.
    pub(super) fn commit_whole(&self, catalog: &mut Catalog) {
        self.asked.store(true, Ordering::Relaxed);
        self.commit(catalog, false);
        self.asked.store(false, Ordering::Relaxed);
    }

    /// Commit what's due as of `now`.
    pub(super) fn commit_as_of(&self, catalog: &mut Catalog, all: bool, now: Instant) {
        self.revise(catalog);
        for (anchor, changes) in self.due(all, now) {
            let mount = catalog.mounts().ok().and_then(|mounts| mounts.into_iter().find(|mount| mount.anchor == anchor && mount.overlay));
            let Some(mount) = mount else {
                continue;
            };
            if self.let_go_with_anchor(catalog, &mount, changes) {
                continue;
            }
            let _doing = crate::doing::now(format!("committing {anchor}"));
            // What's partial is filled first, so nothing's imported with holes
            if let Err(e) = self.filler.complete(catalog, &anchor) {
                eprintln!("{anchor} couldn't be committed, not all of it having been copied: {e}");
                self.touched(&anchor);
                continue;
            }
            // From seeing nothing's changed until what's committed is known
            // to be in place, nothing's to change, or it'd be written over
            // with no copy kept. A change waiting for this commit's database
            // transaction would never finish, so it's this that gives way.
            let holding = std::cell::RefCell::new(None);
            let still = || {
                if holding.borrow().is_none() {
                    let Some(passing) = self.writing.try_pass() else {
                        return false;
                    };
                    *holding.borrow_mut() = Some(passing);
                }
                self.changes(&anchor) == changes
            };
            let was = catalog.anchor_shown(&anchor).ok().flatten();
            let imported = import(catalog, &mount, &still);
            self.imported(&mount.path);
            let gave_way = holding.borrow().is_none();
            drop(holding);
            match imported {
                Ok(Some(value)) => {
                    let slowed = self.of(&anchor, |it| {
                        it.settled = changes;
                        // One asked for says nothing of how often it's written to
                        if !self.asked.load(Ordering::Relaxed) {
                            it.committed(now);
                        }
                        it.slowed(now)
                    });
                    eprintln!("{anchor} is {value} now");
                    let fresh = crate::tags::sniff::fresh(catalog, was.as_ref(), &value);
                    if let Err(e) = catalog.batch(|catalog| crate::tags::reading::note_new(catalog, &fresh)) {
                        eprintln!("what's new in {anchor} wasn't tagged: {e}");
                    }
                    if self.folds.load(Ordering::Relaxed) {
                        self.fold(catalog, &mount);
                    }
                    match slowed {
                        Some(true) => eprintln!("{anchor} is written to often, so it's committed less often, till it's left alone a while"),
                        Some(false) => eprintln!("{anchor} is committed as soon as it's quiet again"),
                        None => {},
                    }
                },
                // Written to meanwhile, and so dirty again: it's committed
                // once that's whole. What was underway may change nothing.
                Ok(None) => {
                    if gave_way {
                        self.touched(&anchor);
                    }
                },
                Err(e) => {
                    eprintln!("{anchor} couldn't be committed, so it stays as it was for now: {e}");
                    self.touched(&anchor);
                },
            }
        }
        self.reconcile(catalog);
    }

    /// Fold what's committed of an overlay out of its work directory and
    /// into the soup (`Catalog::fold`), so the work directory holds only
    /// what's yet to be committed: a moment at a time, holding the lock on
    /// changes only meanwhile, so writing goes on between. It stops once
    /// anything of the anchor's written or open to write, or the anchor's
    /// committed again, till its next commit. A file open to write stays,
    /// as it may be written to yet, and goes at a commit after it's closed.
    fn fold(&self, catalog: &mut Catalog, mount: &Mount) {
        let Ok(Some((value, _))) = catalog.overlay_base(&mount.anchor) else {
            return;
        };
        let paths = Catalog::foldable(mount);
        let mut paths = paths.iter().peekable();
        let mut marked = true;
        while paths.peek().is_some() || marked {
            let underway = self.writing();
            if self.of(&mount.anchor, |it| it.dirty.is_some() || it.unsynced > 0) || !catalog.overlay_base(&mount.anchor).is_ok_and(|base| base.is_some_and(|(now, _)| now == value)) {
                return;
            }
            // What's marked is in what's committed, and would be marked
            // again over it, as a path marked gone that the work directory
            // had something at: so it goes first, which shows nothing new
            if std::mem::take(&mut marked)
                && let Err(e) = catalog.clear_overlay_marks(&mount.anchor, Path::new(""))
            {
                eprintln!("{}'s marks couldn't be cleared, so its work directory stays as it is for now: {e}", mount.anchor);
                return;
            }
            let started = Instant::now();
            while started.elapsed() < FOLDING
                && let Some(rel) = paths.next()
            {
                if fs::symlink_metadata(mount.path.join(rel)).is_ok_and(|meta| self.is_written(meta.ino())) {
                    continue;
                }
                if let Err(e) = catalog.fold(mount, &value, rel) {
                    eprintln!("{} of {} couldn't be moved out of its work directory, so it stays there for now: {e}", rel.display(), mount.anchor);
                    return;
                }
            }
            drop(underway);
        }
    }

    /// Bring overlays into step with what's been set elsewhere, as they can
    /// be: what's in the work directory only says what the anchor was, and it
    /// can't go on saying so over what the anchor's become. See
    /// `Self::bring_into_step`.
    fn reconcile(&self, catalog: &mut Catalog) {
        for mount in catalog.mounts().unwrap_or_default().into_iter().filter(|mount| mount.overlay) {
            if let Err(e) = catalog.note_overlay_base(&mount.anchor) {
                eprintln!("{} has no base noted yet: {e}", mount.anchor);
            }
            // Asked to let go of it (`hk overlay rm`), once nothing of it's
            // open or yet to be committed
            let asked = self.filler.work.as_ref().map(|work| work.join(format!("{}{}", crate::store::overlay::LET_GO, mount.anchor)));
            if let Some(asked) = asked.filter(|asked| asked.exists()) {
                if !self.in_use(&mount.anchor) {
                    match self.bring_into_step(catalog, &mount) {
                        Ok(()) if fs::symlink_metadata(&mount.path).is_err() => {
                            let _ = fs::remove_file(&asked);
                            eprintln!("let go of {}'s work directory, as asked", mount.anchor);
                        },
                        Ok(()) => {},
                        Err(e) => eprintln!("{} couldn't be let go of yet: {e}", mount.anchor),
                    }
                }
                continue;
            }
            if !catalog.overlay_behind(&mount.anchor).unwrap_or(false) || self.in_use(&mount.anchor) {
                continue;
            }
            if let Err(e) = self.bring_into_step(catalog, &mount) {
                eprintln!("{} isn't in step with what it's been set to yet: {e}", mount.anchor);
            }
        }
    }

    /// Let go of an overlay whose anchor's been let go of (`hk anchor rm`):
    /// its work directory, once nothing's in it, and the record of it.
    /// Whether the anchor was let go of, as then nothing of it's committed,
    /// which would hold it again.
    fn let_go_with_anchor(&self, catalog: &Catalog, mount: &Mount, changes: u64) -> bool {
        let anchor = &mount.anchor;
        if !catalog.overlay_let_go(anchor).unwrap_or(false) {
            return false;
        }
        self.of(anchor, |it| it.settled = changes);
        let empty = match fs::read_dir(&mount.path) {
            Ok(mut entries) => entries.next().is_none(),
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        };
        if !empty || self.in_use(anchor) {
            eprintln!("{anchor} has been let go of, so what's in {} isn't committed, as that would hold it again", mount.path.display());
            return true;
        }
        // Only an empty directory is removed
        let removed = fs::remove_dir(&mount.path).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
        match removed.map_err(crate::store::Error::from).and_then(|()| catalog.forget_overlay(anchor)) {
            Ok(()) => eprintln!("{anchor} has been let go of, and so has its work directory now"),
            Err(e) => eprintln!("{anchor} has been let go of, but its work directory couldn't be yet: {e}"),
        }
        true
    }

    /// Whether what's in an anchor's work directory is being written, or has
    /// been and isn't committed: that goes first.
    fn in_use(&self, anchor: &Link) -> bool {
        self.of(anchor, |it| it.dirty.is_some() || it.unsynced > 0 || it.open > 0)
    }

    /// Commit whatever's in an overlay's work directory that isn't committed,
    /// as a fork of what's been set elsewhere if it's anything, then let go of
    /// it all, keeping the blocks it backs, so the mount shows what the anchor
    /// is. Each step leaves what the next can start over from: its blocks
    /// moved out, an overlay imports as it did; and with its files gone too,
    /// it's what it was over, so there's nothing to commit.
    fn bring_into_step(&self, catalog: &mut Catalog, mount: &Mount) -> crate::store::Result<()> {
        let _doing = crate::doing::now(format!("bringing {} into step with what it's been set to", mount.anchor));
        self.filler.complete(catalog, &mount.anchor)?;
        let Some(underway) = self.writing.try_pass() else {
            return Ok(());
        };
        let done = self.let_go(catalog, mount);
        drop(underway);
        done
    }

    /// As `bring_into_step`, for what already holds the lock on changes.
    fn let_go(&self, catalog: &mut Catalog, mount: &Mount) -> crate::store::Result<()> {
        let anchor = &mount.anchor;
        if self.in_use(anchor) {
            return Ok(());
        }
        import(catalog, mount, &|| true)?;
        catalog.preserve_in_place(&mount.path, true)?;
        let skipped = catalog.overlay_skipped(mount)?;
        if let (Some(parent), Some(name)) = (mount.path.parent(), mount.path.file_name())
            && fs::symlink_metadata(&mount.path).is_ok()
        {
            let dropped = parent.join(format!("{DROPPED}{}", name.to_string_lossy()));
            let kept = parent.join(format!("{KEPT}{}", name.to_string_lossy()));
            discard(&dropped)?;
            // What the rules skip was never committed, so it's moved aside
            // and back, not let go of with the rest
            for rel in &skipped {
                if let Some(dir) = kept.join(rel).parent() {
                    fs::create_dir_all(dir)?;
                }
                fs::rename(mount.path.join(rel), kept.join(rel))?;
            }
            fs::rename(&mount.path, &dropped)?;
            put_back(&kept, &mount.path)?;
            discard(&dropped)?;
        }
        self.imported(&mount.path);
        catalog.overlay_dropped(anchor)?;
        eprintln!("{anchor} is {} now, as set elsewhere", catalog.anchor_value(anchor)?.map_or_else(|| "nothing".to_owned(), |value| value.to_string()));
        Ok(())
    }

    /// Ready what the mount before left, before anything's served: what it
    /// was letting go of is gone, and what it left to copy is known.
    pub fn prepare(&self) {
        let catalog = match (self.open)() {
            Ok(catalog) => catalog,
            Err(e) => return eprintln!("not committing what was written before: {e}"),
        };
        if let Some(work) = &self.filler.work {
            for entry in fs::read_dir(work).into_iter().flatten().flatten() {
                let name = entry.file_name();
                if name.as_bytes().starts_with(DROPPED.as_bytes()) {
                    let _ = discard(&entry.path());
                } else if let Some(of) = name.as_bytes().strip_prefix(KEPT.as_bytes())
                    && let Err(e) = put_back(&entry.path(), &work.join(std::ffi::OsStr::from_bytes(of)))
                {
                    eprintln!("what the rules skip, kept at {}, couldn't be put back: {e}", entry.path().display());
                }
            }
        }
        self.filler.load(&catalog);
    }

    /// Commit every overlay mount, as after a mount that ended before it
    /// could: as what's written is, so it waits on what's written
    /// meanwhile, or that on it, and the mount serves as it goes.
    fn recover_with(&self, catalog: &mut Catalog) {
        let _doing = crate::doing::now("committing what the mount before left");
        for mount in catalog.mounts().unwrap_or_default().into_iter().filter(|mount| mount.overlay) {
            self.touched(&mount.anchor);
        }
        self.commit(catalog, true);
        if let Some(work) = &self.filler.work {
            audit(catalog, work);
        }
    }

    /// Ready and commit what the mount before left, all at once.
    #[cfg(test)]
    pub fn recover(&self) {
        self.prepare();
        match (self.open)() {
            Ok(mut catalog) => self.recover_with(&mut catalog),
            Err(e) => eprintln!("not committing what was written before: {e}"),
        }
    }

    /// Commit what's due every so often, until stopped, on a thread of
    /// its own with a catalog of its own.
    pub fn run(self: Arc<Self>) {
        let spawned = std::thread::Builder::new().name("committer".into()).spawn(move || {
            let mut catalog = (self.open)().map_err(|e| eprintln!("not committing what was written before: {e}")).ok();
            if let Some(catalog) = &mut catalog {
                self.recover_with(catalog);
            }
            let mut reconciled = 0u32;
            while !self.stop.load(Ordering::Relaxed) {
                std::thread::sleep(super::write::TICK);
                reconciled = reconciled.wrapping_add(1);
                let asked = self.filler.work.as_ref().map(|work| work.join(crate::store::overlay::COMMIT_NOW)).filter(|asked| asked.exists());
                if asked.is_none() && !reconciled.is_multiple_of(RECONCILE) && !self.written().values().any(|it| it.dirty.is_some()) && self.filler.partials().is_empty() && self.revisions().is_empty() {
                    continue;
                }
                if catalog.is_none() {
                    catalog = (self.open)().map_err(|e| eprintln!("not committing yet: {e}")).ok();
                }
                if let Some(catalog) = &mut catalog {
                    self.filler.step(catalog, FILLS);
                    if let Some(asked) = asked {
                        self.commit_whole(catalog);
                        let _ = fs::remove_file(asked);
                    } else {
                        self.commit(catalog, false);
                    }
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("not committing what's written: {e}");
        }
    }

    /// Stop committing every so often, committing everything now.
    pub fn finish(&self) {
        self.stop.store(true, Ordering::Relaxed);
        match (self.open)() {
            Ok(mut catalog) => self.commit(&mut catalog, true),
            Err(e) => eprintln!("what was written isn't committed yet, and will be when next mounted: {e}"),
        }
    }
}

/// Blocks here, and only here.
struct Here<'a>(&'a Catalog);

impl export::Fetch for Here<'_> {
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
        match self.0.get_block(cid) {
            Ok(Some(block)) => Ok(block.into_data().into_vec()),
            Ok(None) => Err(io::Error::new(io::ErrorKind::NotFound, format!("block {cid} isn't here"))),
            Err(e) => Err(io::Error::other(e)),
        }
    }
}

/// How far back an anchor's history is looked through for the version
/// of a file before the one committed.
const HISTORY: usize = 64;

/// The parts of the file committed at a path of an anchor, about to be
/// written over, each with the part at the same offset of the version
/// of it before: (that older part, the newer). Only what's here is
/// looked at, and nothing if the path's not a file.
fn written_over(catalog: &Catalog, anchor: &Link, rel: &Path) -> Vec<(Link, Link)> {
    let here = Here(catalog);
    let marks = crate::store::overlay::Marks::new();
    let at = |value: &Link| crate::store::overlay::resolve(&here, Some(value.clone()), rel, &marks).ok().flatten().map(|(cid, _)| cid);
    let Some(newer) = catalog.anchor_value(anchor).ok().flatten().as_ref().and_then(at) else {
        return Vec::new();
    };
    let history = catalog.anchor_history(anchor).unwrap_or_default();
    let older = history.iter().rev().take(HISTORY).map(|(_, value)| at(value)).find(|cid| cid.as_ref() != Some(&newer));
    let Some(Some(older)) = older else {
        return Vec::new();
    };
    let (Ok(newer), Ok(older)) = (export::leaves(&here, &newer), export::leaves(&here, &older)) else {
        return Vec::new();
    };
    let older: HashMap<u64, Link> = older.into_iter().collect();
    newer.into_iter().filter_map(|(offset, newer)| older.get(&offset).filter(|older| **older != newer).map(|older| (older.clone(), newer))).collect()
}

/// Import an overlay and set its anchor, unless `still()` says it was
/// written to meanwhile. What it's over may be elsewhere: what's found
/// missing as it's imported is fetched, outside the import's transaction,
/// since the node writing it would wait on that, and it's imported again,
/// as deep as that goes.
/// Say what's in the work directory that may not need to be: what's kept
/// there of an anchor nothing names or keeps, and what's no overlay at all.
/// It only says: letting go is `hk overlay rm`'s.
fn audit(catalog: &Catalog, work: &Path) {
    let overlays = match catalog.overlays(work) {
        Ok(overlays) => overlays,
        Err(e) => {
            eprintln!("not looking over the work directory: {e}");
            return;
        },
    };
    for overlay in overlays.iter().filter(|overlay| overlay.files > 0) {
        match &overlay.anchor {
            Some(anchor) if !overlay.named && !overlay.kept => eprintln!(
                "{} holds {} files, {}, of an anchor nothing names or keeps: `hk overlay rm {anchor}` lets it go",
                overlay.path.display(), overlay.files, crate::health::bytes(overlay.bytes),
            ),
            Some(_) => {},
            None => eprintln!("{} holds {} files, {}, and is no overlay this repo knows of", overlay.path.display(), overlay.files, crate::health::bytes(overlay.bytes)),
        }
    }
}

fn import(catalog: &mut Catalog, mount: &Mount, still: &dyn Fn() -> bool) -> crate::store::Result<Option<Link>> {
    let mut imported = catalog.remount_if(mount, still);
    for _ in 0..FETCH_ROUNDS {
        let missed = catalog.take_missed();
        if imported.is_ok() || missed.is_empty() || !catalog.fetch_missing(&missed) {
            break;
        }
        imported = catalog.remount_if(mount, still);
    }
    imported
}

thread_local! {
    /// The process a removal or rename on this thread is asked by, by pid,
    /// as the kernel says: see `asked_by`.
    static ASKER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Note the process asking for what this thread does next, for saying who
/// removed what an anchor had.
pub(super) fn asked_by(pid: u32) {
    ASKER.with(|asker| asker.set(pid));
}

/// Say that something an anchor had is marked gone, and what asked: so
/// what goes from what's committed can be told apart from a fault.
fn say_gone(anchor: &Link, rel: &Path) {
    let pid = ASKER.with(std::cell::Cell::get);
    let who = fs::read_to_string(format!("/proc/{pid}/comm")).map_or_else(|_| "a process now gone".to_owned(), |name| name.trim().to_owned());
    eprintln!("{anchor}: {} marked gone, as {who} (pid {pid}) asked", rel.display());
}

/// The mode a file in a work directory is given for one asked for: its
/// permission bits, never setuid, setgid or sticky, and always the owner's
/// to read and write, as the mount itself must, to fill it in and import it.
const fn work_mode(mode: u32) -> u32 {
    mode & 0o777 | 0o600
}

/// Give a directory of a work directory an mtime.
fn set_time(path: &Path, at: SystemTime) -> Result<(), Errno> {
    File::open(path).and_then(|dir| dir.set_times(fs::FileTimes::new().set_modified(at))).map_err(|e| io_errno(&e))
}

/// The directory of a work directory something's in, and when it was last
/// changed, before what's done there (see `Soup::over`).
struct Over(Option<(PathBuf, SystemTime)>);

impl Over {
    /// Say it's as it was, as what's been done there changed nothing.
    fn restore(self) -> Result<(), Errno> {
        self.0.map_or(Ok(()), |(path, at)| set_time(&path, at))
    }
}

fn io_errno(e: &io::Error) -> Errno {
    match e.kind() {
        io::ErrorKind::AlreadyExists => Errno::EEXIST,
        io::ErrorKind::DirectoryNotEmpty => Errno::ENOTEMPTY,
        io::ErrorKind::PermissionDenied => Errno::EACCES,
        _ => errno(e),
    }
}

impl Soup {
    fn handles(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Handle>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The anchor and path of an inode, to change something there: brought
    /// into step first, so what's changed is measured from what was seen.
    fn overlay_of(&self, ino: u64) -> Result<(Link, PathBuf), Errno> {
        let (mut anchor, mut rel) = match self.inode(ino)? {
            Inode::Path(anchor, rel, _) if self.work.is_some() => (anchor, rel),
            Inode::Root if self.work.is_some() => (Self::root(&*self.catalog()?)?.ok_or(Errno::EROFS)?, PathBuf::new()),
            _ => return Err(Errno::EROFS),
        };
        loop {
            // Another user's view of an anchor, they've not let this one write
            if !self.catalog()?.may_write(&anchor).map_err(store_errno)? {
                return Err(Errno::EROFS);
            }
            self.catch_up(&anchor)?;
            // What it's now in, as brought into step: each time a path
            // shorter, so it ends
            match self.through_mount_point(&*self.catalog()?, &anchor, &rel)? {
                Some((mounted, rest)) => (anchor, rel) = (mounted, rest),
                None => return Ok((anchor, rel)),
            }
        }
    }

    /// An overlay about to be changed, if it's behind what's been set
    /// elsewhere, with nothing of its own to commit: into step now, not when
    /// next it's looked at, or what's written to what the mount showed would
    /// seem written to what it was over. The caller holds the lock on changes.
    fn catch_up(&self, anchor: &Link) -> Result<(), Errno> {
        let catalog = self.catalog()?;
        if !catalog.overlay_behind(anchor).map_err(store_errno)? || self.committer.in_use(anchor) {
            return Ok(());
        }
        let Some(mount) = catalog.mounts().map_err(store_errno)?.into_iter().find(|mount| mount.overlay && &mount.anchor == anchor) else {
            return Ok(());
        };
        drop(catalog);
        let mut own = (self.open)().map_err(store_errno)?;
        own.wait_for_writers(super::WRITER_WAIT).map_err(store_errno)?;
        self.committer.filler.complete(&own, anchor).map_err(|e| io_errno(&e))?;
        self.committer.let_go(&mut own, &mount).map_err(store_errno)
    }

    /// Before what's at a path of an anchor's work directory, or under it,
    /// is changed or removed: what it was committed as, imported in place,
    /// is kept, so the anchor's history stays whole. What's `leaving` its
    /// path is moved into the shards whole, unless something has it open to
    /// write, as that would write what's kept; what's changed where it is
    /// is copied.
    fn keep_committed(&self, catalog: &Catalog, anchor: &Link, rel: &Path, leaving: bool) -> Result<(), Errno> {
        let Some(path) = self.work_path(anchor, rel) else {
            return Ok(());
        };
        if self.committer.fresh().iter().any(|fresh| path.starts_with(fresh)) {
            return Ok(());
        }
        let writing = self.handles().values().any(|handle| handle.writable && handle.anchor.as_ref() == Some(anchor) && handle.rel.starts_with(rel));
        catalog.preserve_in_place(&path, leaving && !writing).map_err(store_errno)?;
        // Kept whole, a version can't be a delta, which this then skips
        self.committer.revisions().extend(written_over(catalog, anchor, rel));
        self.committer.fresh().insert(path);
        Ok(())
    }

    /// An anchor's work directory, making it an overlay mount if it isn't
    /// one yet. An anchor mounted on files imported in place is theirs to
    /// change, not this.
    fn prepare(&self, catalog: &Catalog, anchor: &Link) -> Result<PathBuf, Errno> {
        let dir = self.work_path(anchor, Path::new("")).ok_or(Errno::EROFS)?;
        match catalog.mounts().map_err(store_errno)?.into_iter().find(|mount| &mount.anchor == anchor) {
            Some(mount) if mount.overlay => {},
            Some(_) => return Err(Errno::EROFS),
            None => {
                catalog
                    .mount(&Mount { anchor: anchor.clone(), path: dir.clone(), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true })
                    .map_err(store_errno)?;
                catalog.overlay_in_step(anchor).map_err(store_errno)?;
            },
        }
        Ok(dir)
    }

    /// When a directory of an anchor was last changed, as it's shown, if
    /// there's one there.
    fn changed_at(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Option<SystemTime> {
        match self.kind_at(catalog, anchor, rel, self.at(catalog, anchor, rel).ok()?).ok()? {
            Kind::Directory(meta) => Some(meta.time().unwrap_or(std::time::SystemTime::UNIX_EPOCH)),
            _ => None,
        }
    }

    /// A directory of an anchor in its work directory, made there if it's
    /// only what the anchor had, with those over it: each still shown as
    /// last changed when it was, as this changes nothing in them.
    fn dirs(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<PathBuf, Errno> {
        let path = self.work_path(anchor, rel).ok_or(Errno::EROFS)?;
        if fs::symlink_metadata(&path).is_ok() {
            return Ok(path);
        }
        let at = self.changed_at(catalog, anchor, rel);
        let over = self.over(catalog, anchor, rel)?;
        match fs::create_dir(&path) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(io_errno(&e)),
            _ => {},
        }
        if let Some(at) = at {
            set_time(&path, at)?;
        }
        over.restore()?;
        Ok(path)
    }

    /// Make sure the directories over a path of an anchor are in its work
    /// directory (see [`Self::dirs`]), and say when the one it's in was
    /// last changed, to put that back if what's done there changes nothing
    /// anyone sees.
    fn over(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<Over, Errno> {
        let Some(parent) = rel.parent() else {
            // The anchor itself, in the directory of them all
            Self::parents(&self.work_path(anchor, rel).ok_or(Errno::EROFS)?)?;
            return Ok(Over(None));
        };
        let path = self.dirs(catalog, anchor, parent)?;
        let at = fs::symlink_metadata(&path).and_then(|meta| meta.modified()).map_err(|e| io_errno(&e))?;
        Ok(Over(Some((path, at))))
    }

    /// Note the directory a path of an anchor is in as changed now, as by
    /// what's only said by marks, which its work directory doesn't see.
    fn stirred(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<(), Errno> {
        rel.parent().map_or(Ok(()), |parent| set_time(&self.dirs(catalog, anchor, parent)?, SystemTime::now()))
    }

    /// Make sure the directories over a path of a work directory are
    /// there.
    fn parents(path: &Path) -> Result<(), Errno> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| io_errno(&e))?;
        }
        Ok(())
    }

    /// A file of an anchor, in its work directory: copied there if it's
    /// only what the anchor had, unless it's to be emptied anyway.
    fn materialize(&self, catalog: &Catalog, anchor: &Link, rel: &Path, truncate: bool) -> Result<PathBuf, Errno> {
        self.prepare(catalog, anchor)?;
        let path = self.work_path(anchor, rel).ok_or(Errno::EROFS)?;
        if !truncate && fs::symlink_metadata(&path).is_ok() {
            return Ok(path);
        }
        let over = self.over(catalog, anchor, rel)?;
        let made = self.copied_up(catalog, anchor, rel, truncate, path);
        over.restore()?;
        made
    }

    /// As `materialize`, once the directories over it are there.
    fn copied_up(&self, catalog: &Catalog, anchor: &Link, rel: &Path, truncate: bool, path: PathBuf) -> Result<PathBuf, Errno> {
        if fs::symlink_metadata(&path).is_ok() {
            if truncate {
                // What was there may be kept whole, moved away, so it's
                // made again as it was, empty
                let mode = fs::symlink_metadata(&path).map_err(|e| io_errno(&e))?.permissions();
                self.keep_committed(catalog, anchor, rel, true)?;
                self.filler.cut(catalog, anchor, rel, 0).map_err(|e| io_errno(&e))?;
                let file = File::options().write(true).create(true).truncate(true).open(&path).map_err(|e| io_errno(&e))?;
                file.set_permissions(mode).map_err(|e| io_errno(&e))?;
            }
            return Ok(path);
        }
        let (cid, _) = Self::base_at(catalog, anchor, rel)?.ok_or(Errno::ENOENT)?;
        let (size, meta) = match Self::timed(catalog, &cid, export::stat(catalog, &cid).map_err(|e| errno(&e))?)? {
            Kind::File(size, meta) => (if truncate { 0 } else { size }, meta),
            Kind::Directory(_) => return Err(Errno::EISDIR),
            Kind::Symlink(_) => return Err(Errno::EINVAL),
        };
        // As big as it is, its chunks copied as they're read and written,
        // and the rest in the background; or copied now, if it's no more
        // than one, which needs nothing written of it to the database, and
        // so nothing to wait for if something else is writing there
        let make = || File::create_new(&path).and_then(|file| file.set_len(size));
        if size > 0 && size <= CHUNK {
            let data = export::read_at(catalog, &cid, 0, usize::try_from(size).map_err(|_| Errno::EFBIG)?).map_err(|e| errno(&e))?;
            File::create_new(&path).and_then(|mut file| file.write_all(&data)).map_err(|e| io_errno(&e))?;
        } else if size > 0 {
            self.filler.add(catalog, Partial::new(anchor.clone(), rel.to_path_buf(), cid, size), make).map_err(|e| io_errno(&e))?;
        } else {
            make().map_err(|e| io_errno(&e))?;
        }
        // With the mode it had, the default if it said none, and the mtime,
        // if it's all here now: one filled in as it's read and written
        // takes the time it's written
        fs::set_permissions(&path, fs::Permissions::from_mode(work_mode(meta.mode_or_default()))).map_err(|e| io_errno(&e))?;
        if let Some(time) = meta.time().filter(|_| !truncate && size <= CHUNK) {
            File::open(&path).and_then(|file| file.set_times(fs::FileTimes::new().set_modified(time))).map_err(|e| io_errno(&e))?;
        }
        Ok(path)
    }

    /// Set a file's mode or mtime, as `chmod` and `touch` do: in the work
    /// directory, copied there first if it's only what the anchor had. A
    /// directory's mtime is set likewise, but not its mode, nor anything of
    /// a symlink, nor what's not an anchor's. A file's mtime is set once the file's
    /// all there, so filling it in doesn't move it, and once what it was
    /// committed as is kept, since the mtime is part of what says a file
    /// imported in place is unchanged.
    pub fn set_meta(&self, ino: u64, mode: Option<u32>, mtime: Option<SystemTime>) -> Result<(), Errno> {
        if mode.is_none() && mtime.is_none() {
            return Ok(());
        }
        let (path, anchor) = if let Inode::Loose(name) = self.inode(ino)? {
            (self.loose_path(&name).ok_or(Errno::EROFS)?, None)
        } else {
            // Nothing else keeps them, as before they were kept at all
            let Ok((anchor, rel)) = self.overlay_of(ino) else {
                return Ok(());
            };
            let catalog = self.catalog()?;
            match self.at(&catalog, &anchor, &rel)? {
                Some(At::Work(meta)) if meta.is_file() => {},
                Some(At::Base(cid, _)) if matches!(export::stat(&*catalog, &cid).map_err(|e| errno(&e))?, Kind::File(..)) => {},
                Some(at) => {
                    if let Some(time) = mtime
                        && self.kind_at(&catalog, &anchor, &rel, Some(at))?.is_dir()
                    {
                        self.prepare(&catalog, &anchor)?;
                        set_time(&self.dirs(&catalog, &anchor, &rel)?, time)?;
                        self.committer.touched(&anchor);
                    }
                    return Ok(());
                },
                None => return Err(Errno::ENOENT),
            }
            if mtime.is_some() {
                self.keep_committed(&catalog, &anchor, &rel, false)?;
            }
            let path = self.materialize(&catalog, &anchor, &rel, false)?;
            if mtime.is_some() {
                let len = fs::metadata(&path).map_err(|e| io_errno(&e))?.len();
                self.filler.fill(&catalog, &anchor, &rel, 0, usize::try_from(len).unwrap_or(usize::MAX), None).map_err(|e| io_errno(&e))?;
            }
            (path, Some(anchor))
        };
        if let Some(mode) = mode {
            fs::set_permissions(&path, fs::Permissions::from_mode(work_mode(mode))).map_err(|e| io_errno(&e))?;
        }
        if let Some(time) = mtime {
            File::open(&path).and_then(|file| file.set_times(fs::FileTimes::new().set_modified(time))).map_err(|e| io_errno(&e))?;
        }
        if let Some(anchor) = &anchor {
            self.committer.touched(anchor);
        }
        Ok(())
    }

    /// A handle for a file open, `unsynced` if opening it changed it.
    fn handle(&self, file: File, anchor: Option<Link>, rel: PathBuf, writable: bool, unsynced: bool) -> u64 {
        let fh = self.next_handle.fetch_add(1, Ordering::Relaxed);
        if unsynced && let Some(anchor) = &anchor {
            self.committer.unsynced(anchor, true);
        }
        if writable && let Some(anchor) = &anchor {
            self.committer.opened(anchor, true);
        }
        if writable && let Ok(meta) = file.metadata() {
            self.committer.writer(meta.ino(), true);
        }
        self.handles().insert(fh, Handle { file: Arc::new(file), anchor, rel, writable, unsynced, orphan: None, linked: None });
        fh
    }

    /// What's needed of an open file to use it, so the handles aren't locked
    /// meanwhile: waiting for the database, say, nothing else need wait.
    fn handle_of(&self, fh: u64) -> Option<Opened> {
        self.handles().get(&fh).map(|handle| Opened {
            file: Arc::clone(&handle.file),
            anchor: handle.anchor.clone(),
            rel: handle.rel.clone(),
            writable: handle.writable,
            orphan: handle.orphan.clone(),
            linked: handle.linked.clone(),
        })
    }

    /// Fill what's about to be read or written of an open file, if it's
    /// partial.
    fn fill_open(&self, open: &Opened, offset: u64, size: usize, writing: Option<(u64, u64)>) -> Result<(), Errno> {
        if let Some(anchor) = &open.anchor {
            return self.filler.fill(&*self.catalog()?, anchor, &open.rel, offset, size, writing).map_err(|e| io_errno(&e));
        }
        if let Some(orphan) = &open.orphan {
            return Filler::fill_orphan(&*self.catalog()?, orphan, &open.file, offset, size, writing).map_err(|e| io_errno(&e));
        }
        Ok(())
    }

    /// Open files follow a path and what's under it moved, or, with no `to`,
    /// removed. What was at `to`, replaced, is at no path any more: those who
    /// have it open go on with it, as with any unlinked file, but it's not
    /// what's there and it's no part of the anchor.
    fn retarget(&self, anchor: &Link, from: &Path, to: Option<&Path>, orphans: &[(PathBuf, SharedPartial)]) -> (Vec<Link>, Vec<Link>) {
        let (mut settled, mut closed) = (Vec::new(), Vec::new());
        for handle in self.handles().values_mut().filter(|handle| handle.anchor.as_ref() == Some(anchor)) {
            if let Some((to, rest)) = to.and_then(|to| Some((to, handle.rel.strip_prefix(from).ok()?))) {
                handle.rel = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            } else if handle.rel.starts_with(to.unwrap_or(from)) {
                settled.extend(handle.settled().cloned());
                if handle.writable {
                    closed.extend(handle.anchor.clone());
                }
                handle.orphan = orphans.iter().find(|(path, _)| *path == handle.rel).map(|(_, partial)| Arc::clone(partial));
                handle.anchor = None;
            }
        }
        (settled, closed)
    }

    /// Partial files and open files moved, or gone, as `Filler::moving` says,
    /// with `swap` moving the file itself.
    fn moving(&self, catalog: &Catalog, anchor: &Link, from: &Path, to: Option<&Path>, swap: impl FnOnce() -> io::Result<()>) -> Result<(), Errno> {
        let (mut settled, mut closed) = (Vec::new(), Vec::new());
        let done = self.filler.moving(catalog, anchor, from, to, |orphans| (settled, closed) = self.retarget(anchor, from, to, orphans), swap);
        // What's gone needn't be synced for its anchor to be committed
        for anchor in settled {
            self.committer.unsynced(&anchor, false);
        }
        for anchor in closed {
            self.committer.opened(&anchor, false);
        }
        done.map_err(|e| io_errno(&e))
    }

    /// Note an open file's been written to.
    fn note_written(&self, fh: u64) {
        let unsynced = self.handles().get_mut(&fh).and_then(|handle| handle.written().cloned());
        if let Some(anchor) = unsynced {
            self.committer.unsynced(&anchor, true);
        }
    }

    fn pins(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Link>> {
        locked(&self.pinned)
    }

    /// Whether a handle's of a file open to write.
    pub(super) fn is_writable(&self, fh: u64) -> bool {
        self.handles().get(&fh).is_some_and(|handle| handle.writable)
    }

    /// The anchor and path of a file open in a work directory.
    pub(super) fn written_at(&self, fh: u64) -> Option<(Link, PathBuf)> {
        self.handles().get(&fh).and_then(|handle| Some((handle.anchor.clone()?, handle.rel.clone())))
    }

    /// Open a file, to write if `write`: what's written goes to a copy of
    /// it in its anchor's work directory. Returns a handle, or 0 for what's
    /// read straight from the soup.
    pub fn open(&self, ino: u64, write: bool, truncate: bool) -> Result<u64, Errno> {
        if let Inode::Loose(name) = self.inode(ino)? {
            let path = self.loose_path(&name).ok_or(Errno::ENOENT)?;
            let file = File::options().read(true).write(write).truncate(truncate).open(path).map_err(|e| io_errno(&e))?;
            return Ok(self.handle(file, None, PathBuf::new(), write, false));
        }
        if !write {
            let inode = match self.inode(ino)? {
                Inode::Path(anchor, rel, via) => match self.through_mount_point(&*self.catalog()?, &anchor, &rel)? {
                    Some((mounted, rest)) => Inode::Path(mounted, rest, via),
                    None => Inode::Path(anchor, rel, via),
                },
                inode => inode,
            };
            if let Inode::Path(anchor, rel, _) = inode.clone()
                && let Some(path) = self.work_path(&anchor, &rel)
                // To write too, as it may be partial, and be replaced while
                // it's open, when what it's short of can only be filled by this
                && let Ok(file) = File::options().read(true).write(true).open(&path).or_else(|_| File::open(&path))
            {
                return Ok(self.handle(file, Some(anchor), rel, false, false));
            }
            if let Inode::Path(anchor, rel, _) = inode
                && let Some((cid, _)) = Self::base_at(&*self.catalog()?, &anchor, &rel)?
            {
                let fh = self.next_handle.fetch_add(1, Ordering::Relaxed);
                self.pins().insert(fh, cid);
                return Ok(fh);
            }
            return Ok(0);
        }
        let (anchor, rel) = self.overlay_of(ino)?;
        let catalog = self.catalog()?;
        let path = self.materialize(&catalog, &anchor, &rel, truncate)?;
        let file = File::options().read(true).write(true).open(path).map_err(|e| io_errno(&e))?;
        if truncate {
            self.committer.touched(&anchor);
        }
        Ok(self.handle(file, Some(anchor), rel, true, truncate))
    }

    /// Read from an open file, if it's one with a handle.
    pub fn read_handle(&self, fh: u64, offset: u64, size: usize) -> Option<Result<Vec<u8>, Errno>> {
        if let Some(read) = self.served.read(fh, offset, size) {
            return Some(read);
        }
        let pinned = self.pins().get(&fh).cloned();
        if let Some(cid) = pinned {
            return Some(self.catalog().and_then(|catalog| export::read_at(&*catalog, &cid, offset, size).map_err(|e| errno(&e))));
        }
        let mut open = self.handle_of(fh)?;
        if let Some(cid) = open.linked.clone() {
            match self.relinked(fh, &open, false) {
                Ok(Some(now)) => open = now,
                Ok(None) => return Some(self.catalog().and_then(|catalog| export::read_at(&*catalog, &cid, offset, size).map_err(|e| errno(&e)))),
                Err(e) => return Some(Err(e)),
            }
        }
        loop {
            if let Err(e) = self.fill_open(&open, offset, size, None) {
                return Some(Err(e));
            }
            // Moved while it was being filled, what was filled mayn't have
            // been this, which reads aren't held back from
            match self.handle_of(fh) {
                Some(now) if !now.is_at(&open) => open = now,
                _ => return Some(super::read_file(&open.file, offset, size)),
            }
        }
    }

    /// Write to an open file.
    pub fn write(&self, fh: u64, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        if let Some(written) = self.served.write(fh, offset, data) {
            return written;
        }
        let mut open = self.handle_of(fh).filter(|open| open.writable).ok_or(Errno::EBADF)?;
        if open.linked.is_some() {
            open = self.relinked(fh, &open, true)?.ok_or(Errno::EBADF)?;
        }
        if let Some(anchor) = &open.anchor {
            self.keep_committed(&*self.catalog()?, anchor, &open.rel, false)?;
        }
        let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
        self.fill_open(&open, offset, data.len(), Some((offset, len)))?;
        self.note_written(fh);
        open.file.write_all_at(data, offset).map_err(|e| io_errno(&e))?;
        if let Some(anchor) = open.anchor {
            self.committer.touched(&anchor);
        }
        Ok(data.len())
    }

    /// Sync an open file, its data alone if `data_only`: what's written
    /// to it is whole, so its anchor can be committed though it's open.
    pub fn fsync(&self, fh: u64, data_only: bool) -> Result<(), Errno> {
        if let Some(synced) = self.served.fsync(fh, data_only) {
            return synced;
        }
        let Some(Opened { file, .. }) = self.handle_of(fh) else {
            // Read straight from the soup: nothing to sync
            return Ok(());
        };
        if data_only { file.sync_data() } else { file.sync_all() }.map_err(|e| io_errno(&e))?;
        let settled = self.handles().get_mut(&fh).and_then(|handle| handle.settled().cloned());
        if let Some(anchor) = settled {
            self.committer.unsynced(&anchor, false);
        }
        Ok(())
    }

    /// Copy from one open file to another open to write, as `cp` asks the
    /// kernel to (`copy_file_range`), returning how much is copied. All of
    /// a file the soup has, to an empty file, is copied by naming its
    /// block there, as a hard link does, so nothing's read or written;
    /// anything else is read and written, `COPY_STEP` at most at a time.
    pub fn copy_range(&self, (ino_in, fh_in, off_in): (u64, u64, u64), (fh_out, off_out): (u64, u64), len: u64) -> Result<u64, Errno> {
        if let Some(copied) = self.copy_by_naming((ino_in, off_in), (fh_out, off_out), len)? {
            return Ok(copied);
        }
        let step = usize::try_from(len.min(COPY_STEP)).unwrap_or(usize::MAX);
        let data = self.read_handle(fh_in, off_in, step).unwrap_or_else(|| self.read(ino_in, off_in, step))?;
        if data.is_empty() {
            return Ok(0);
        }
        Ok(u64::try_from(self.write(fh_out, off_out, &data)?).unwrap_or(u64::MAX))
    }

    /// `copy_range` by naming a block: if what's copied is all of a file
    /// the soup has, unchanged here, to an empty file open to write once,
    /// the path that's open names its block from then on. A copy carried
    /// on past what one answer can say, or past the end, copies nothing
    /// more. None for any other copy.
    fn copy_by_naming(&self, (ino_in, off_in): (u64, u64), (fh_out, off_out): (u64, u64), len: u64) -> Result<Option<u64>, Errno> {
        let Some(open) = self.handle_of(fh_out).filter(|open| open.writable) else {
            return Ok(None);
        };
        let (Some(anchor), Inode::Path(from_anchor, from, _)) = (open.anchor.clone(), self.inode(ino_in)?) else {
            return Ok(None);
        };
        let catalog = self.catalog()?;
        let (from_anchor, from) = self.through_mount_point(&catalog, &from_anchor, &from)?.unwrap_or((from_anchor, from));
        // What the anchor has there, or a file in the work directory that's
        // still just what it was committed as, as committed files stay
        // there unless they're folded out
        let (cid, tsize) = match self.at(&catalog, &from_anchor, &from)? {
            Some(At::Base(cid, tsize)) => (cid, tsize),
            Some(At::Work(meta)) => match self.committed_as(&catalog, &from_anchor, &from, &meta)? {
                Some(base) => base,
                None => return Ok(None),
            },
            None => return Ok(None),
        };
        let Kind::File(size, _) = export::stat(&*catalog, &cid).map_err(|e| errno(&e))? else {
            return Ok(None);
        };
        if open.linked.as_ref() == Some(&cid) && off_in == off_out {
            return Ok(Some(size.saturating_sub(off_in).min(len)));
        }
        let changed_under = catalog.overlay_marks(&from_anchor).map_err(store_errno)?.keys().any(|path| path != &from && path.starts_with(&from));
        let empty = open.file.metadata().is_ok_and(|meta| meta.len() == 0);
        let alone = self.handles().values().filter(|handle| handle.anchor.as_ref() == Some(&anchor) && handle.rel == open.rel).count() == 1;
        if off_in != 0 || off_out != 0 || len < size || size == 0 || open.linked.is_some() || changed_under || !empty || !alone {
            return Ok(None);
        }
        self.prepare(&catalog, &anchor)?;
        match fs::remove_file(self.work_path(&anchor, &open.rel).ok_or(Errno::EROFS)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_errno(&e)),
            _ => {},
        }
        catalog.clear_overlay_marks(&anchor, &open.rel).map_err(store_errno)?;
        catalog.set_overlay_mark(&anchor, &open.rel, &Some((cid.clone(), tsize.unwrap_or_default()))).map_err(store_errno)?;
        drop(catalog);
        if let Some(handle) = self.handles().get_mut(&fh_out) {
            handle.linked = Some(cid);
        }
        self.committer.touched(&anchor);
        Ok(Some(size))
    }

    /// What a file in the work directory was committed as, if it's still
    /// just that, unchanged and not open to write: as committed files stay
    /// there unless they're folded out, it's named again by that block.
    pub(super) fn committed_as(&self, catalog: &Catalog, anchor: &Link, rel: &Path, meta: &fs::Metadata) -> Result<crate::store::overlay::Base, Errno> {
        if !meta.is_file() || self.handles().values().any(|handle| handle.writable && handle.anchor.as_ref() == Some(anchor) && handle.rel == rel) {
            return Ok(None);
        }
        let Some((cid, tsize)) = Self::base_at(catalog, anchor, rel)? else {
            return Ok(None);
        };
        let work = self.work_path(anchor, rel).ok_or(Errno::EROFS)?;
        Ok(catalog.imported_in_place(&work, meta, &cid).map_err(store_errno)?.then_some((cid, tsize)))
    }

    /// A handle whose path was made to name a block by copying it whole,
    /// open again on the file its path has in the work directory, if it
    /// has one, or if `writing`, once it's copied out to be written to, as
    /// any file the soup has is. None if it's to read from the block still.
    fn relinked(&self, fh: u64, open: &Opened, writing: bool) -> Result<Option<Opened>, Errno> {
        let Some(anchor) = &open.anchor else {
            // At no path any more: what's open is all there is
            if let Some(handle) = self.handles().get_mut(&fh) {
                handle.linked = None;
            }
            return Ok(writing.then(|| self.handle_of(fh)).flatten());
        };
        let path = self.work_path(anchor, &open.rel).ok_or(Errno::EROFS)?;
        let path = match (fs::symlink_metadata(&path).is_ok(), writing) {
            (true, _) => path,
            (false, true) => self.materialize(&*self.catalog()?, anchor, &open.rel, false)?,
            (false, false) => return Ok(None),
        };
        let file = File::options().read(true).write(open.writable).open(path).map_err(|e| io_errno(&e))?;
        if open.writable
            && let (Ok(was), Ok(now)) = (open.file.metadata(), file.metadata())
        {
            self.committer.writer(was.ino(), false);
            self.committer.writer(now.ino(), true);
        }
        if let Some(handle) = self.handles().get_mut(&fh) {
            handle.file = Arc::new(file);
            handle.linked = None;
        }
        Ok(self.handle_of(fh))
    }

    /// Close a file.
    pub fn release(&self, fh: u64) {
        if self.served.release(fh) {
            return;
        }
        self.pins().remove(&fh);
        if let Some(mut handle) = self.handles().remove(&fh)
            && handle.writable
        {
            if let Ok(meta) = handle.file.metadata() {
                self.committer.writer(meta.ino(), false);
            }
            if let Some(anchor) = handle.settled() {
                self.committer.unsynced(anchor, false);
            }
            if let Some(anchor) = &handle.anchor {
                self.committer.touched(anchor);
                self.committer.opened(anchor, false);
            }
        }
    }

    /// Make a file, open to write.
    pub fn create(&self, parent: u64, name: &OsStr) -> Result<(FileAttr, u64), Errno> {
        self.create_with(parent, name, crate::unixfs::Meta::FILE_MODE)
    }

    /// Make a file, open to write, with a mode if it's new.
    pub fn create_with(&self, parent: u64, name: &OsStr, mode: u32) -> Result<(FileAttr, u64), Errno> {
        if self.inode(parent)? == Inode::Anchors {
            // Not an anchor: a loose file, as an editor writes beside a file
            // anchor to rename over it
            let path = self.loose_path(name.as_bytes()).ok_or(Errno::EROFS)?;
            Self::parents(&path)?;
            let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).map_err(|e| io_errno(&e))?;
            let fh = self.handle(file, None, PathBuf::new(), true, false);
            return Ok((self.resolve(parent, name)?, fh));
        }
        let (anchor, rel) = self.overlay_of(parent)?;
        let rel = rel.join(name);
        let catalog = self.catalog()?;
        self.prepare(&catalog, &anchor)?;
        self.keep_committed(&catalog, &anchor, &rel, true)?;
        let path = self.work_path(&anchor, &rel).ok_or(Errno::EROFS)?;
        self.over(&catalog, &anchor, &rel)?;
        let new = fs::symlink_metadata(&path).is_err();
        let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).map_err(|e| io_errno(&e))?;
        if new {
            file.set_permissions(fs::Permissions::from_mode(work_mode(mode))).map_err(|e| io_errno(&e))?;
        }
        drop(catalog);
        self.committer.touched(&anchor);
        let fh = self.handle(file, Some(anchor), rel, true, false);
        Ok((self.resolve(parent, name)?, fh))
    }

    /// Make a directory: at the top, a new anchor, which the root anchor
    /// names.
    pub fn mkdir(&self, parent: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        self.mkdir_by(parent, name, None)
    }

    /// Make a directory, as `app` does if it's known: at the top, or
    /// where the rules say to detach it, a new anchor, mounted there.
    pub fn mkdir_by(&self, parent: u64, name: &OsStr, app: Option<&str>) -> Result<FileAttr, Errno> {
        if self.inode(parent)? == Inode::Root {
            return self.anchor_at(parent, name, None);
        }
        let (anchor, rel) = self.overlay_of(parent)?;
        let catalog = self.catalog()?;
        let settings = self.settings_for(&catalog, parent, name.as_bytes(), true, app)?;
        // How many copies is said of an anchor's keep, so takes one
        if settings.detach == Some(true) || (settings.copies.is_some() && settings.detach.is_none()) {
            drop(catalog);
            return self.anchor_at(parent, name, settings.copies);
        }
        self.prepare(&catalog, &anchor)?;
        fs::create_dir_all(self.dirs(&catalog, &anchor, &rel)?.join(name)).map_err(|e| io_errno(&e))?;
        drop(catalog);
        self.committer.touched(&anchor);
        self.resolve(parent, name)
    }

    /// A new anchor, an empty directory, mounted at a name in a directory:
    /// kept, asking for `copies` failures to lose what's in it, if it says.
    fn anchor_at(&self, parent: u64, name: &OsStr, copies: Option<usize>) -> Result<FileAttr, Errno> {
        use crate::cid::CidVersion;
        let (at, rel) = self.overlay_of(parent)?;
        if parent == super::ROOT && super::TOP.iter().any(|(top, _)| OsStr::new(top) == name) {
            return Err(Errno::EEXIST);
        }
        let catalog = self.catalog()?;
        if self.at(&catalog, &at, &rel.join(name))?.is_some() {
            return Err(Errno::EEXIST);
        }
        let empty = crate::unixfs::node_block(&[], &crate::unixfs::Data::directory().with_meta(crate::unixfs::Meta::now()));
        catalog.put_block(&empty, CidVersion::V1).map_err(store_errno)?;
        let anchor = catalog.new_anchor().map_err(store_errno)?;
        catalog.set_anchor(&anchor, &empty.cid().clone().into()).map_err(store_errno)?;
        if let Some(copies) = copies {
            catalog.keep_copies(&anchor, copies).map_err(store_errno)?;
        }
        drop(catalog);
        self.symlink(parent, name, &Path::new("/anchors").join(anchor.to_string()))?;
        // The link, mounting the anchor
        self.resolve(parent, name)
    }

    /// Make a symlink.
    pub fn symlink(&self, parent: u64, name: &OsStr, target: &Path) -> Result<FileAttr, Errno> {
        let (anchor, rel) = self.overlay_of(parent)?;
        let catalog = self.catalog()?;
        self.prepare(&catalog, &anchor)?;
        let path = self.dirs(&catalog, &anchor, &rel)?.join(name);
        std::os::unix::fs::symlink(self.stored(&catalog, target)?, path).map_err(|e| io_errno(&e))?;
        drop(catalog);
        self.committer.touched(&anchor);
        // What symlink makes must be a symlink, though the kernel's next
        // look finds a mount point, if it's to an anchor
        self.resolve_kept(parent, name)
    }

    /// A hard link, as near as a soup has one: a second name for what a
    /// file or symlink is now, in its anchor or another. What an anchor had
    /// is named again by its block, copying nothing; what's in a work
    /// directory is copied. The two names don't share what's written to
    /// them after, so each still counts one link: to share writes, a file
    /// is made an anchor first, as a file anchor is linked as itself.
    pub fn hard_link(&self, ino: u64, new_parent: u64, new_name: &OsStr) -> Result<FileAttr, Errno> {
        let (anchor, from) = match self.inode(ino)? {
            Inode::Path(anchor, from, _) => (anchor, from),
            // A file of `cid/` or `tags/`, which is a block and no more
            Inode::Node(block, _) => return self.link_block(&block, new_parent, new_name),
            _ => return Err(Errno::EPERM),
        };
        // As it is now, set elsewhere or not
        self.catch_up(&anchor)?;
        let (anchor, from) = self.through_mount_point(&*self.catalog()?, &anchor, &from)?.unwrap_or((anchor, from));
        let (other, to) = self.overlay_of(new_parent)?;
        let to = to.join(new_name);
        let catalog = self.catalog()?;
        if self.at(&catalog, &other, &to)?.is_some() {
            return Err(Errno::EEXIST);
        }
        if self.kind(&catalog, &Inode::Path(anchor.clone(), from.clone(), None))?.is_dir() {
            return Err(Errno::EPERM);
        }
        // A file anchor is linked as itself: a mount point, showing
        // whatever it's set to, in both places. The kernel must have a file
        // back, as what's linked is one
        if from.as_os_str().is_empty() {
            drop(catalog);
            self.symlink(new_parent, new_name, &Path::new("/anchors").join(anchor.to_string()))?;
            return self.resolve(new_parent, new_name);
        }
        self.prepare(&catalog, &other)?;
        self.keep_committed(&catalog, &other, &to, true)?;
        catalog.clear_overlay_marks(&other, &to).map_err(store_errno)?;
        self.graft(&catalog, (&anchor, &from), (&other, &to), false)?;
        self.stirred(&catalog, &other, &to)?;
        drop(catalog);
        self.committer.touched(&other);
        self.resolve_kept(new_parent, new_name)
    }

    /// A file reached by its block, as under `cid/` or `tags/`, linked into
    /// an anchor: named there by a mark, as what an anchor had is, so
    /// nothing's copied.
    fn link_block(&self, block: &Link, new_parent: u64, new_name: &OsStr) -> Result<FileAttr, Errno> {
        let (other, to) = self.overlay_of(new_parent)?;
        let to = to.join(new_name);
        let catalog = self.catalog()?;
        if self.at(&catalog, &other, &to)?.is_some() {
            return Err(Errno::EEXIST);
        }
        if !matches!(export::stat(&*catalog, block).map_err(|e| errno(&e))?, Kind::File(..)) {
            return Err(Errno::EPERM);
        }
        let tsize = catalog.linked_size(block.multihash()).map_err(store_errno)?.unwrap_or_default();
        self.prepare(&catalog, &other)?;
        self.keep_committed(&catalog, &other, &to, true)?;
        catalog.clear_overlay_marks(&other, &to).map_err(store_errno)?;
        catalog.set_overlay_mark(&other, &to, &Some((block.clone(), tsize))).map_err(store_errno)?;
        self.stirred(&catalog, &other, &to)?;
        drop(catalog);
        self.committer.touched(&other);
        self.resolve_kept(new_parent, new_name)
    }

    /// What's at a path of an anchor, as it is now, put at a path of this
    /// or another anchor where nothing is: what the anchor had, with
    /// nothing changed under it, by a mark naming its block, so a mount
    /// point under it too; a file or symlink in the work directory copied,
    /// or if `moving`, moved there, still what backs what it was committed
    /// as; a directory entry by entry. A file is filled first from what
    /// the anchor had, or it would have holes.
    fn graft(&self, catalog: &Catalog, (anchor, from): (&Link, &Path), (other, to): (&Link, &Path), moving: bool) -> Result<(), Errno> {
        let work_from = self.work_path(anchor, from).ok_or(Errno::EROFS)?;
        let work_to = self.work_path(other, to).ok_or(Errno::EROFS)?;
        match self.at(catalog, anchor, from)?.ok_or(Errno::ENOENT)? {
            At::Base(cid, size) if !catalog.overlay_marks(anchor).map_err(store_errno)?.keys().any(|path| path != from && path.starts_with(from)) => {
                catalog.set_overlay_mark(other, to, &Some((cid, size.unwrap_or_default()))).map_err(store_errno)
            },
            At::Work(meta) if !meta.is_dir() => {
                if !moving
                    && let Some((cid, tsize)) = self.committed_as(catalog, anchor, from, &meta)?
                {
                    return catalog.set_overlay_mark(other, to, &Some((cid, tsize.unwrap_or_default()))).map_err(store_errno);
                }
                self.over(catalog, other, to)?;
                if !meta.file_type().is_symlink() {
                    self.filler.fill(catalog, anchor, from, 0, usize::try_from(meta.len()).unwrap_or(usize::MAX), None).map_err(|e| io_errno(&e))?;
                }
                if moving {
                    fs::rename(&work_from, &work_to).map_err(|e| io_errno(&e))?;
                    catalog.moved_in_place(&work_from, &work_to).map_err(store_errno)?;
                    self.committer.moved(&work_from, &work_to);
                    Ok(())
                } else if meta.file_type().is_symlink() {
                    std::os::unix::fs::symlink(fs::read_link(&work_from).map_err(|e| io_errno(&e))?, &work_to).map_err(|e| io_errno(&e))
                } else {
                    fs::copy(&work_from, &work_to).map(drop).map_err(|e| io_errno(&e))
                }
            },
            _ => {
                let at = self.changed_at(catalog, anchor, from);
                self.over(catalog, other, to)?;
                fs::create_dir_all(&work_to).map_err(|e| io_errno(&e))?;
                for (name, _) in self.overlay_entries(catalog, anchor, from, &None)? {
                    let name = OsStr::from_bytes(&name);
                    self.graft(catalog, (anchor, &from.join(name)), (other, &to.join(name)), moving)?;
                }
                at.map_or(Ok(()), |at| set_time(&work_to, at))
            },
        }
    }

    /// Mark a path gone if the anchor had anything there, else forget its
    /// marks.
    fn gone(catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<(), Errno> {
        catalog.clear_overlay_marks(anchor, rel).map_err(store_errno)?;
        if Self::base_at(catalog, anchor, rel)?.is_some() {
            catalog.set_overlay_mark(anchor, rel, &None).map_err(store_errno)?;
            say_gone(anchor, rel);
        }
        Ok(())
    }

    /// Remove a file or symlink: under a tag of `tags/`, untag what's
    /// there of that tag, which stays wherever else it is.
    pub fn unlink(&self, parent: u64, name: &OsStr) -> Result<(), Errno> {
        match self.inode(parent)? {
            Inode::Anchors => {
                let path = self.loose_path(name.as_bytes()).filter(|path| path.exists()).ok_or(Errno::EPERM)?;
                return fs::remove_file(path).map_err(|e| io_errno(&e));
            },
            Inode::Tag(tag) => return self.untag_named(&tag, name),
            _ => {},
        }
        let (anchor, rel) = self.overlay_of(parent)?;
        let rel = rel.join(name);
        let catalog = self.catalog()?;
        match self.at(&catalog, &anchor, &rel)?.ok_or(Errno::ENOENT)? {
            At::Work(meta) if meta.is_dir() => return Err(Errno::EISDIR),
            At::Work(_) => {
                self.keep_committed(&catalog, &anchor, &rel, true)?;
                self.moving(&catalog, &anchor, &rel, None, || Ok(()))?;
                // Unless it's been moved away to be kept
                match fs::remove_file(self.work_path(&anchor, &rel).ok_or(Errno::EROFS)?) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_errno(&e)),
                    _ => {},
                }
            },
            At::Base(..) => {},
        }
        self.prepare(&catalog, &anchor)?;
        Self::gone(&catalog, &anchor, &rel)?;
        self.stirred(&catalog, &anchor, &rel)?;
        drop(catalog);
        self.committer.touched(&anchor);
        Ok(())
    }

    /// Untag what's under a tag of `tags/` by this name of it, in a
    /// writable mount. A query's entries are what several tags say, so
    /// there's no one tag to take from them.
    fn untag_named(&self, tag: &str, name: &OsStr) -> Result<(), Errno> {
        if self.work.is_none() {
            return Err(Errno::EROFS);
        }
        // The write lock is the caller's, as for every unlink
        let catalog = self.catalog()?;
        let (tag_link, _) = crate::tags::whole_tag(&catalog, tag).map_err(store_errno)?.ok_or(Errno::EPERM)?;
        let Inode::Node(block, _) = self.tagged_named(&catalog, tag, name)? else {
            return Err(Errno::ENOENT);
        };
        catalog.untag(&block, &tag_link).map_err(store_errno)?;
        // Every listing worked out of tags, queries too, may have had it
        self.tag_entries.lock().unwrap_or_else(PoisonError::into_inner).clear();
        Ok(())
    }

    /// Remove an empty directory, or a mount point or a linked view,
    /// whatever's in it: the link goes, and what it's to is as it was, as
    /// an unmount.
    pub fn rmdir(&self, parent: u64, name: &OsStr) -> Result<(), Errno> {
        let (anchor, rel) = self.overlay_of(parent)?;
        let rel = rel.join(name);
        let catalog = self.catalog()?;
        match self.kind_kept(&catalog, &Inode::Path(anchor.clone(), rel.clone(), None))? {
            Kind::Symlink(target) if in_soup(&target) => {
                drop(catalog);
                return self.unlink(parent, name);
            },
            Kind::Directory(_) => {},
            _ => return Err(Errno::ENOTDIR),
        }
        if !self.overlay_entries(&catalog, &anchor, &rel, &None)?.is_empty() {
            return Err(Errno::ENOTEMPTY);
        }
        if let Some(path) = self.work_path(&anchor, &rel)
            && path.is_dir()
        {
            fs::remove_dir(path).map_err(|e| io_errno(&e))?;
        }
        self.prepare(&catalog, &anchor)?;
        Self::gone(&catalog, &anchor, &rel)?;
        self.stirred(&catalog, &anchor, &rel)?;
        drop(catalog);
        self.committer.touched(&anchor);
        Ok(())
    }

    /// Rename within an anchor: what's in the work directory moves there,
    /// and what the anchor had moves by marks, copying nothing.
    pub fn rename(&self, parent: u64, name: &OsStr, new_parent: u64, new_name: &OsStr, no_replace: bool) -> Result<(), Errno> {
        if self.inode(parent)? == Inode::Anchors || self.inode(new_parent)? == Inode::Anchors {
            return self.rename_loose(parent, name, new_parent, new_name, no_replace);
        }
        let (anchor, from) = self.overlay_of(parent)?;
        let (other, to) = self.overlay_of(new_parent)?;
        let (from, to) = (from.join(name), to.join(new_name));
        if anchor != other {
            return self.rename_between((parent, name, &anchor, &from), (new_parent, new_name, &other, &to), no_replace);
        }
        if from == to {
            return Ok(());
        }
        if to.starts_with(&from) {
            return Err(Errno::EINVAL);
        }
        let catalog = self.catalog()?;
        let source = self.kind(&catalog, &Inode::Path(anchor.clone(), from.clone(), None))?;
        if self.at(&catalog, &anchor, &to)?.is_some() {
            if no_replace {
                return Err(Errno::EEXIST);
            }
            // A mount point's shown as the directory it mounts, never empty
            if self.mount_point_at(&catalog, &anchor, &to)? {
                return Err(Errno::ENOTEMPTY);
            }
            let replaced = self.kind(&catalog, &Inode::Path(anchor.clone(), to.clone(), None))?;
            match (source.is_dir(), replaced.is_dir()) {
                (false, true) => return Err(Errno::EISDIR),
                (true, false) => return Err(Errno::ENOTDIR),
                (true, true) if !self.overlay_entries(&catalog, &anchor, &to, &None)?.is_empty() => return Err(Errno::ENOTEMPTY),
                _ => {},
            }
        }
        self.prepare(&catalog, &anchor)?;
        // What's replaced leaves its path; what's moved is what it was,
        // where it's moved to
        self.keep_committed(&catalog, &anchor, &to, true)?;
        let base = Self::base_at(&catalog, &anchor, &from)?;
        let (work_from, work_to) = (self.work_path(&anchor, &from).ok_or(Errno::EROFS)?, self.work_path(&anchor, &to).ok_or(Errno::EROFS)?);
        // It's exactly what was there: what the anchor had, or nothing
        let mark = base.map(|(cid, size)| (cid, size.unwrap_or_default()));
        // Something new saved over what the anchor had, as editors save,
        // leaves that marked gone beneath it till it's committed
        let saved_over = mark.is_none() && Self::base_at(&catalog, &anchor, &to)?.is_some();
        let marks = || -> Result<(), Errno> {
            catalog.clear_overlay_marks(&anchor, &to).map_err(store_errno)?;
            catalog.move_overlay_marks(&anchor, &from, &to).map_err(store_errno)?;
            catalog.set_overlay_mark(&anchor, &to, &mark).map_err(store_errno)?;
            if saved_over {
                say_gone(&anchor, &to);
            }
            if Self::base_at(&catalog, &anchor, &from)?.is_some() {
                catalog.set_overlay_mark(&anchor, &from, &None).map_err(store_errno)?;
                say_gone(&anchor, &from);
            }
            Ok(())
        };
        // Whatever's reading must find one or the other at `to`, so what's
        // there is replaced, never removed first. The inodes go with it, so
        // nothing's taken for what it replaced.
        let moved_inodes = |inodes: &mut Inodes| {
            inodes.renamed(&anchor, &from, (&anchor, &to));
            inodes.via_moved(&(parent, name.as_bytes().to_vec()), &(new_parent, new_name.as_bytes().to_vec()));
        };
        if fs::symlink_metadata(&work_from).is_ok() {
            self.over(&catalog, &anchor, &to)?;
            self.moving(&catalog, &anchor, &from, Some(&to), || {
                let mut inodes = self.inodes();
                fs::rename(&work_from, &work_to)?;
                moved_inodes(&mut inodes);
                drop(inodes);
                Ok(())
            })?;
            catalog.moved_in_place(&work_from, &work_to).map_err(store_errno)?;
            self.committer.moved(&work_from, &work_to);
            marks()?;
        } else {
            // Only what the anchor had moves: nothing in the work directory
            // replaces what's there, so it's the marks that say what is
            marks()?;
            self.moving(&catalog, &anchor, &to, None, || {
                let mut inodes = self.inodes();
                match fs::symlink_metadata(&work_to) {
                    Ok(meta) if meta.is_dir() => fs::remove_dir(&work_to)?,
                    Ok(_) => fs::remove_file(&work_to)?,
                    Err(_) => {},
                }
                moved_inodes(&mut inodes);
                drop(inodes);
                Ok(())
            })?;
        }
        self.stirred(&catalog, &anchor, &from)?;
        self.stirred(&catalog, &anchor, &to)?;
        drop(catalog);
        self.committer.touched(&anchor);
        Ok(())
    }

    /// Rename from one anchor to another: what's there is grafted where
    /// it's going, moving what's in the work directory and naming the
    /// rest by its blocks, then goes from where it was, kept in its
    /// anchor's history. A mount point, there or under it, moves as the
    /// link it is, the anchor it names untouched. What's open to write
    /// there goes with what's writing it (see `carry`).
    fn rename_between(&self, (parent, name, anchor, from): (u64, &OsStr, &Link, &Path), (new_parent, new_name, other, to): (u64, &OsStr, &Link, &Path), no_replace: bool) -> Result<(), Errno> {
        let catalog = self.catalog()?;
        let source = self.kind_kept(&catalog, &Inode::Path(anchor.clone(), from.to_path_buf(), None))?;
        // Into the anchor it names, it would be all that reached it
        if let Kind::Symlink(target) = &source
            && target.strip_prefix(b"/anchors/").and_then(|rest| rest.split(|&byte| byte == b'/').next()) == Some(other.to_string().as_bytes())
        {
            return Err(Errno::EINVAL);
        }
        let directory = source.is_dir() || self.mount_point_at(&catalog, anchor, from)?;
        // What it replaces must be what it could: an empty directory for a
        // directory, else a file or symlink
        if self.at(&catalog, other, to)?.is_some() {
            if no_replace {
                return Err(Errno::EEXIST);
            }
            let replaced = self.kind_kept(&catalog, &Inode::Path(other.clone(), to.to_path_buf(), None))?;
            match (directory, replaced.is_dir() || self.mount_point_at(&catalog, other, to)?) {
                (true, true) if replaced.is_dir() && self.overlay_entries(&catalog, other, to, &None)?.is_empty() => self.rmdir(new_parent, new_name)?,
                (true, true) => return Err(Errno::ENOTEMPTY),
                (true, false) => return Err(Errno::ENOTDIR),
                (false, true) => return Err(Errno::EISDIR),
                (false, false) => self.unlink(new_parent, new_name)?,
            }
        }
        self.prepare(&catalog, other)?;
        self.keep_committed(&catalog, other, to, true)?;
        catalog.clear_overlay_marks(other, to).map_err(store_errno)?;
        self.graft(&catalog, (anchor, from), (other, to), true)?;
        self.carry((anchor, from), (other, to));
        self.stirred(&catalog, other, to)?;
        self.prepare(&catalog, anchor)?;
        self.keep_committed(&catalog, anchor, from, true)?;
        let work_from = self.work_path(anchor, from).ok_or(Errno::EROFS)?;
        self.moving(&catalog, anchor, from, None, || match fs::symlink_metadata(&work_from) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&work_from),
            Ok(_) => fs::remove_file(&work_from),
            Err(_) => Ok(()),
        })?;
        Self::gone(&catalog, anchor, from)?;
        self.stirred(&catalog, anchor, from)?;
        drop(catalog);
        let mut inodes = self.inodes();
        inodes.renamed(anchor, from, (other, to));
        inodes.via_moved(&(parent, name.as_bytes().to_vec()), &(new_parent, new_name.as_bytes().to_vec()));
        drop(inodes);
        self.committer.touched(anchor);
        self.committer.touched(other);
        Ok(())
    }

    /// Files open to write under a path go with it to another anchor, as
    /// their files in the work directory have, by `rename(2)`: so what's
    /// writing goes on writing the same file, now the other anchor's, and
    /// that anchor, not this one, waits for it to be closed and synced
    /// before it's committed. As an app saves a file and then trashes it,
    /// its close may not yet have reached the mount.
    fn carry(&self, (anchor, from): (&Link, &Path), (other, to): (&Link, &Path)) {
        let (mut opened, mut unsynced) = (0usize, 0usize);
        for handle in self.handles().values_mut().filter(|handle| handle.writable && handle.anchor.as_ref() == Some(anchor)) {
            let Ok(rest) = handle.rel.strip_prefix(from) else {
                continue;
            };
            handle.rel = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            handle.anchor = Some(other.clone());
            opened = opened.saturating_add(1);
            unsynced = unsynced.saturating_add(usize::from(handle.unsynced));
        }
        for _ in 0..opened {
            self.committer.opened(anchor, false);
            self.committer.opened(other, true);
        }
        for _ in 0..unsynced {
            self.committer.unsynced(anchor, false);
            self.committer.unsynced(other, true);
        }
    }

    /// Where a path of an anchor is now, if it, or a directory above it,
    /// has become a mount point since the kernel looked it up, as when
    /// `hk fs anchor` makes it one from outside the mount: the anchor
    /// mounted there, and the rest of the path in it. The kernel keeps what
    /// it looked up for a second (`TTL`); meanwhile its inode is the path as
    /// it is now, not a symlink it never saw.
    pub(super) fn through_mount_point(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<Option<(Link, PathBuf)>, Errno> {
        // What's there, and no symlink, has no mount point over it, as
        // nothing's reached through one in its anchor: so most paths are
        // looked up once
        if matches!(self.kind_kept(catalog, &Inode::Path(anchor.clone(), rel.to_path_buf(), None)), Ok(Kind::File(..) | Kind::Directory(_))) {
            return Ok(None);
        }
        let mut prefix = PathBuf::new();
        for (index, part) in rel.components().enumerate() {
            prefix.push(part);
            let Ok(Kind::Symlink(target)) = self.kind_kept(catalog, &Inode::Path(anchor.clone(), prefix.clone(), None)) else {
                continue;
            };
            let Some(rest) = target.strip_prefix(b"/anchors/").filter(|_| to_anchor(&target)) else {
                return Ok(None);
            };
            let mut parts = Path::new(OsStr::from_bytes(rest)).components();
            let mounted = parts.next().and_then(|id| id.as_os_str().to_str()).and_then(|id| id.parse::<Link>().ok()).ok_or(Errno::EIO)?;
            let below: PathBuf = rel.components().skip(index.saturating_add(1)).collect();
            return Ok(Some((mounted, parts.as_path().join(below))));
        }
        Ok(None)
    }

    /// Whether a path of an anchor is a mount point or a linked view. One is never taken as
    /// an empty directory to rename over, so no anchor's link is lost to
    /// a rename.
    fn mount_point_at(&self, catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<bool, Errno> {
        Ok(matches!(self.kind_kept(catalog, &Inode::Path(anchor.clone(), rel.to_path_buf(), None))?, Kind::Symlink(target) if in_soup(&target)))
    }

    /// Where a loose file of `anchors/` is kept.
    pub(super) fn loose_path(&self, name: &[u8]) -> Option<PathBuf> {
        Some(self.work.as_ref()?.join(".loose").join(OsStr::from_bytes(name)))
    }

    /// The loose files of `anchors/`.
    pub(super) fn loose(&self) -> Vec<Vec<u8>> {
        self.work.as_ref()
            .and_then(|work| fs::read_dir(work.join(".loose")).ok())
            .map(|dir| dir.flatten().map(|entry| entry.file_name().as_bytes().to_vec()).collect())
            .unwrap_or_default()
    }

    /// Rename in `anchors/`: a loose file to another name, or over a file
    /// anchor, which is then what it is, as an editor saves. Anchors
    /// themselves don't move.
    fn rename_loose(&self, parent: u64, name: &OsStr, new_parent: u64, new_name: &OsStr, no_replace: bool) -> Result<(), Errno> {
        if self.inode(parent)? != Inode::Anchors || self.inode(new_parent)? != Inode::Anchors {
            return Err(Errno::EXDEV);
        }
        let from = self.loose_path(name.as_bytes()).filter(|path| path.exists()).ok_or(Errno::EPERM)?;
        let replaced = self.resolve(new_parent, new_name).ok().map(|attr| attr.ino.0);
        if no_replace && replaced.is_some() {
            return Err(Errno::EEXIST);
        }
        if let Some(Inode::Path(anchor, rel, _)) = replaced.map(|ino| self.inode(ino)).transpose()? {
            if self.kind(&*self.catalog()?, &Inode::Path(anchor.clone(), rel.clone(), None))?.is_dir() {
                return Err(Errno::EISDIR);
            }
            let catalog = self.catalog()?;
            let to = self.prepare(&catalog, &anchor)?;
            self.keep_committed(&catalog, &anchor, &rel, true)?;
            self.moving(&catalog, &anchor, &rel, None, || Ok(()))?;
            drop(catalog);
            Self::parents(&to)?;
            fs::rename(&from, &to).map_err(|e| io_errno(&e))?;
            self.inodes().became(&Inode::Loose(name.as_bytes().to_vec()), Inode::Path(anchor.clone(), rel, None));
            self.committer.touched(&anchor);
        } else {
            let to = self.loose_path(new_name.as_bytes()).ok_or(Errno::EROFS)?;
            fs::rename(&from, &to).map_err(|e| io_errno(&e))?;
            self.inodes().became(&Inode::Loose(name.as_bytes().to_vec()), Inode::Loose(new_name.as_bytes().to_vec()));
        }
        Ok(())
    }

    /// Change a file's size: copying it to the work directory, if it isn't
    /// there yet.
    pub fn truncate(&self, ino: u64, fh: Option<u64>, size: u64) -> Result<(), Errno> {
        if let Some(Opened { file, anchor, rel, orphan, .. }) = fh.and_then(|fh| self.handle_of(fh)).filter(|open| open.writable) {
            if let Some(anchor) = &anchor {
                let catalog = self.catalog()?;
                self.keep_committed(&catalog, anchor, &rel, false)?;
                self.filler.cut(&catalog, anchor, &rel, size).map_err(|e| io_errno(&e))?;
            }
            if let Some(orphan) = &orphan {
                Filler::fill_orphan(&*self.catalog()?, orphan, &file, size, 1, None).map_err(|e| io_errno(&e))?;
                locked(orphan).cut(size);
            }
            if let Some(fh) = fh {
                self.note_written(fh);
            }
            file.set_len(size).map_err(|e| io_errno(&e))?;
            if let Some(anchor) = &anchor {
                self.committer.touched(anchor);
            }
            return Ok(());
        }
        if let Inode::Loose(name) = self.inode(ino)? {
            let path = self.loose_path(&name).ok_or(Errno::EROFS)?;
            return File::options().write(true).open(path).and_then(|file| file.set_len(size)).map_err(|e| io_errno(&e));
        }
        let (anchor, rel) = self.overlay_of(ino)?;
        let catalog = self.catalog()?;
        self.keep_committed(&catalog, &anchor, &rel, false)?;
        let path = self.materialize(&catalog, &anchor, &rel, size == 0)?;
        self.filler.cut(&catalog, &anchor, &rel, size).map_err(|e| io_errno(&e))?;
        File::options().write(true).open(path).and_then(|file| file.set_len(size)).map_err(|e| io_errno(&e))?;
        drop(catalog);
        self.committer.touched(&anchor);
        Ok(())
    }

    /// Commit everything written now, rather than once it settles.
    pub fn commit(&self) {
        match (self.open)() {
            Ok(mut catalog) => self.committer.commit(&mut catalog, true),
            Err(e) => eprintln!("not committing: {e}"),
        }
    }

    /// Start committing as what's written settles, having committed what
    /// was written before.
    pub fn start(&self) {
        if self.work.is_some() {
            // What the root names is kept through it
            match (self.open)().and_then(|catalog| catalog.keep_root()) {
                Ok(Some(keep)) => eprintln!("the root anchor is kept now, by {keep}"),
                Ok(None) => {},
                Err(e) => eprintln!("the root anchor couldn't be kept, so what it names may be collected: {e}"),
            }
            // What the mount before left is committed as the mount serves,
            // which a lot left would keep waiting
            self.committer.prepare();
            Arc::clone(&self.committer).run();
        }
    }

    /// Stop, committing everything written.
    pub fn finish(&self) {
        if self.work.is_some() {
            self.committer.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written() -> Written {
        Written::new(crate::claim::anchor().expect("anchor"))
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// What was moved aside goes back under what's there, replacing
    /// nothing, as when a mount stopped before it was all put back.
    #[test]
    fn whats_kept_aside_is_put_back_beside_whats_there() {
        let scratch = crate::testutil::Scratch::new("put-back");
        let (kept, to) = (scratch.path().join(".kept-a"), scratch.path().join("a"));
        fs::create_dir_all(kept.join("dir")).expect("mkdir");
        fs::create_dir_all(to.join("dir")).expect("mkdir");
        fs::write(kept.join("dir/film.part"), b"half").expect("write");
        fs::write(kept.join("both.part"), b"aside").expect("write");
        fs::write(to.join("both.part"), b"there").expect("write");
        put_back(&kept, &to).expect("put back");
        assert_eq!(fs::read(to.join("dir/film.part")).expect("read"), b"half");
        assert_eq!(fs::read(to.join("both.part")).expect("read"), b"there", "nothing replaced");
        assert_eq!(fs::read(kept.join("both.part")).expect("read"), b"aside", "and what would have, left");
        assert!(!kept.join("dir").exists(), "what's empty gone");
        put_back(&scratch.path().join(".kept-none"), &to).expect("nothing to put back");
    }

    #[test]
    fn whats_open_is_committed_once_synced() {
        let t = Instant::now();
        let mut it = written();
        it.unsynced = 1;
        it.dirty = Some((t, t));
        assert!(!it.due(t + secs(3600)), "open and written, never synced: maybe not whole");
        it.unsynced = 0;
        it.dirty = Some((t, t + secs(1)));
        assert!(!it.due(t + secs(1)), "synced, but not yet quiet");
        assert!(it.due(t + secs(2)));
    }

    /// Written to each `every` seconds for `times` times from `from`, and
    /// looked at each second, as the mount does more often: how long each
    /// commit's first write waited.
    fn waits(it: &mut Written, from: Instant, every: u64, times: u64) -> Vec<u64> {
        let mut waits = Vec::new();
        let mut first = None;
        for second in 0..every.saturating_mul(times) {
            let now = from.checked_add(secs(second)).expect("soon");
            if second.is_multiple_of(every) {
                let since = *first.get_or_insert(now);
                it.dirty = Some((since, now));
            }
            if it.due(now) {
                it.committed(now);
                it.dirty = None;
                waits.push(now.saturating_duration_since(first.take().expect("written")).as_secs());
            }
        }
        waits
    }

    #[test]
    fn whats_never_quiet_is_committed_when_stale() {
        let t = Instant::now();
        let mut it = written();
        it.dirty = Some((t, t + secs(4)));
        assert!(!it.due(t + secs(4)));
        it.dirty = Some((t, t + secs(5)));
        assert!(it.due(t + secs(5)), "written to for STALE without a break");
        // Which, for a day, settles at one every four minutes or so
        let waits = waits(&mut written(), t, 1, 86_400);
        assert!((300..500).contains(&waits.len()), "{} commits", waits.len());
        assert!(waits.iter().all(|wait| *wait < 300), "and never waits long: {waits:?}");
    }

    /// A database that writes with pauses is slowed as one without is.
    #[test]
    fn whats_written_all_day_is_committed_less_often() {
        let waits = waits(&mut written(), Instant::now(), 10, 8_640);
        assert!((300..700).contains(&waits.len()), "{} commits", waits.len());
    }

    /// What someone saves now and then goes at once, or nearly, however
    /// long they're at it.
    #[test]
    fn saves_are_committed_promptly() {
        let t = Instant::now();
        assert!(waits(&mut written(), t, 10, 20).iter().all(|wait| *wait <= 2), "twenty in a row");
        let hours = waits(&mut written(), t, 60, 180);
        assert!(hours.iter().take(30).all(|wait| *wait <= 5), "the first half hour: {hours:?}");
        assert!(hours.iter().all(|wait| *wait <= 120), "{hours:?}");
    }

    #[test]
    fn the_wait_shrinks_while_its_left_alone() {
        let t = Instant::now();
        let mut it = written();
        let _ = waits(&mut it, t, 1, 14_400);
        let at = |hours: u64| t + secs(14_400 + 3600 * hours);
        let left: Vec<Duration> = (0..6).map(|hours| it.wait(at(hours))).collect();
        assert!(left[0] > secs(180), "{left:?}");
        assert!(left.windows(2).all(|pair| pair[1] < pair[0]), "{left:?}");
        assert!(left[2] < secs(15) && left[4] < secs(1), "{left:?}");
        assert_eq!((it.slowed(at(0)), it.slowed(at(0)), it.slowed(at(5))), (Some(true), None, Some(false)));
        // What it's had written just then goes once it's quiet for a little
        it.dirty = Some((at(0), at(0)));
        assert!(!it.due(at(0) + secs(1)) && it.due(at(0) + secs(6)));
        // Unless the rules say it's to be longer
        it.floor = secs(3600);
        assert!(!it.due(at(0) + secs(600)) && it.due(at(1) + secs(1)));
    }
}
