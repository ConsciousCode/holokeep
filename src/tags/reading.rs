//! Reading what's new in the soup, in the background: what type each file
//! is (`sniff`), and the words of those that are text (`store::words`).
//!
//! Adding a file only notes it as unread, in the same transaction, so
//! adding is as quick as it was and nothing's missed if it's stopped. The
//! node reads what's unread soon after, a batch at a time. Where no node
//! runs, `hk add` reads what it added itself, once it's added.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::sniff::{BATCH, Here, MIME, SNIFFED, sniff};
use crate::cid::CidRef as _;
use crate::export;
use crate::model::Link;
use crate::store::words::{TEXT, Words};
use crate::store::{Catalog, Result};

/// How often the node looks for what's unread.
const EVERY: Duration = Duration::from_secs(1);

/// How often it looks for text files whose words it hasn't, as what other
/// machines added and tagged, and words of files let go of.
const SETTLE_EVERY: Duration = Duration::from_mins(10);

/// How long it waits after something's gone wrong.
const RETRY: Duration = Duration::from_secs(30);

/// Tag files by the names they've come in under, and note them as unread.
pub fn note_new(catalog: &Catalog, files: &[(PathBuf, Link)]) -> Result<()> {
    let Some(claims) = catalog.claims() else {
        return Ok(());
    };
    for (path, cid) in files {
        let has = claims.tags(cid.multihash())?;
        let has: Vec<&str> = has.iter().filter_map(crate::claim::tag_name).collect();
        for name in path.file_name().map(super::extensions).unwrap_or_default().iter().filter(|name| !has.contains(&name.as_str())) {
            if let Some(tag) = crate::claim::tag(name) {
                catalog.tag(cid, &tag)?;
            }
        }
        if !has.iter().any(|tag| tag.starts_with(MIME)) {
            catalog.note_unread(cid)?;
        }
    }
    Ok(())
}

/// Read a batch of what's unread: how many files that was.
///
/// Those with no type are tagged with it, and the words of those that are
/// text are indexed. What isn't held here is passed over, as the machine
/// that has it reads it.
pub fn read_some(catalog: &mut Catalog, words: &mut Words) -> Result<usize> {
    let files = catalog.unread(BATCH)?;
    if files.is_empty() {
        return Ok(0);
    }
    let mut read: Vec<(&Link, Vec<u8>)> = files.iter().filter_map(|file| Some((file, export::read_at(&Here(catalog), file, 0, SNIFFED).ok()?))).collect();
    let heads: Vec<Vec<u8>> = read.iter_mut().map(|(_, head)| std::mem::take(head)).collect();
    let types = sniff(&heads)?;
    let texts: Vec<(&Link, &[u8])> = read.iter().zip(&heads).zip(&types)
        .filter(|(_, types)| types.iter().any(|tag| tag == TEXT))
        .map(|(((file, _), head), _)| (*file, head.as_slice()))
        .collect();
    words.add(&texts)?;
    catalog.batch(|catalog| {
        for ((file, _), types) in read.iter().zip(&types) {
            // Tagged since it was noted, perhaps by another machine
            let known = match catalog.claims() {
                Some(claims) => claims.tags(file.multihash())?.iter().filter_map(crate::claim::tag_name).any(|tag| tag.starts_with(MIME)),
                None => true,
            };
            if !known {
                types.iter().filter_map(|name| crate::claim::tag(name)).try_for_each(|tag| catalog.tag(file, &tag).map(drop))?;
            }
        }
        files.iter().try_for_each(|file| catalog.note_read(file))
    })?;
    Ok(files.len())
}

/// Bring the index into step with what's tagged as text and held here: how
/// many files it gained, and how many it let go of.
pub fn settle(catalog: &Catalog, words: &mut Words, stop: &AtomicBool) -> Result<(usize, usize)> {
    let (missing, extra) = catalog.words_behind(words)?;
    words.forget(&extra)?;
    let mut gained = 0usize;
    for files in missing.chunks(BATCH) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let read: Vec<(&Link, Vec<u8>)> = files.iter().filter_map(|file| Some((file, export::read_at(&Here(catalog), file, 0, SNIFFED).ok()?))).collect();
        words.add(&read.iter().map(|(file, head)| (*file, head.as_slice())).collect::<Vec<_>>())?;
        gained = gained.saturating_add(read.len());
    }
    Ok((gained, extra.len()))
}

/// Read all that's unread now, as where no node would.
pub fn read_all(catalog: &mut Catalog) -> Result<()> {
    if let Some(mut words) = catalog.words()? {
        while read_some(catalog, &mut words)? > 0 {}
    }
    Ok(())
}

/// Read what's unread as it comes, on a thread of its own with its own
/// catalog, giving way to anything else that wants the processor, until
/// `stop`.
pub fn run(repo: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("reading".into())
        .spawn(move || {
            // On Linux this is the thread's alone, and what it starts has it
            // too, as `file`
            let _ = rustix::process::nice(10);
            let wait = |how_long: Duration| {
                let started = Instant::now();
                while !stop.load(Ordering::Relaxed) && started.elapsed() < how_long {
                    std::thread::sleep(Duration::from_millis(250));
                }
            };
            while !stop.load(Ordering::Relaxed) {
                if let Err(e) = reading(&repo, &stop, &wait) {
                    eprintln!("not reading what's new for now: {e}");
                    wait(RETRY);
                }
            }
        })
        .map_err(|e| eprintln!("not reading what's new: {e}"))
        .ok();
}

/// Read and settle by turns, until `stop` or something goes wrong.
fn reading(repo: &Path, stop: &AtomicBool, wait: &dyn Fn(Duration)) -> Result<()> {
    let mut catalog = Catalog::open_repo(repo)?;
    let mut settled: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let Some(mut words) = catalog.words()? else {
            return Ok(());
        };
        if catalog.unread(1)?.is_empty() {
            if settled.is_none_or(|at| at.elapsed() >= SETTLE_EVERY) {
                let _doing = crate::doing::now("indexing the words of text files");
                let (gained, lost) = settle(&catalog, &mut words, stop)?;
                if gained > 0 || lost > 0 {
                    eprintln!("the words of {gained} more text files can be found, and {lost} are let go of");
                }
                settled = Some(Instant::now());
            }
            wait(EVERY);
            continue;
        }
        let _doing = crate::doing::now("reading what's new");
        read_some(&mut catalog, &mut words)?;
    }
    Ok(())
}
