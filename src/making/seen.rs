//! What commands were seen to make, kept on this machine for the user to
//! say or not (`hk derive seen`).
//!
//! It's in a file of its own in the repo, `seen.db`, as it's a list of
//! guesses: none of it is signed, sent or needed, and deleting it loses
//! only them.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, TransactionBehavior};

/// The file it's in, in the repo.
const FILE: &str = "seen.db";
/// How long one `hk` waits for another to be done with it.
const WAIT: Duration = Duration::from_secs(10);

/// A file seen being made, and the files any of which it may be from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Making {
    /// Where it is, as `crate::making` has it: under `anchors/`.
    pub path: PathBuf,
    pub block: String,
    pub by: Option<String>,
    /// When, in seconds since the epoch.
    pub at: i64,
    pub from: Vec<(PathBuf, String)>,
}

pub struct Seen(Connection);

impl Seen {
    pub fn open(repo: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(repo.join(FILE))?;
        conn.busy_timeout(WAIT)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS made (path BLOB PRIMARY KEY, block TEXT NOT NULL, by TEXT, at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS source (
                 made BLOB NOT NULL REFERENCES made (path) ON UPDATE CASCADE ON DELETE CASCADE,
                 path BLOB NOT NULL, block TEXT NOT NULL,
                 PRIMARY KEY (made, path)
             ) WITHOUT ROWID;",
        )?;
        Ok(Self(conn))
    }

    /// Keep what's been made, in place of what was there before it.
    pub fn record(&mut self, makings: &[Making]) -> rusqlite::Result<()> {
        let change = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for making in makings {
            let path = making.path.as_os_str().as_bytes();
            change.prepare_cached("DELETE FROM made WHERE path = ?1")?.execute([path])?;
            change.prepare_cached("INSERT INTO made (path, block, by, at) VALUES (?1, ?2, ?3, ?4)")?.execute((path, &making.block, &making.by, making.at))?;
            for (source, block) in &making.from {
                change.prepare_cached("INSERT INTO source (made, path, block) VALUES (?1, ?2, ?3)")?.execute((path, source.as_os_str().as_bytes(), block))?;
            }
        }
        change.commit()
    }

    /// Follow what's been moved, and what's in it.
    pub fn moved(&mut self, from: &Path, to: &Path) -> rusqlite::Result<()> {
        let (from, to) = (from.as_os_str().as_bytes(), to.as_os_str().as_bytes());
        let change = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // `0` is what's after `/`, so this is all that's under it
        change.execute(
            "UPDATE OR REPLACE made SET path = CAST(?2 || substr(path, length(?1) + 1) AS BLOB)
             WHERE path = ?1 OR (path > CAST(?1 || x'2f' AS BLOB) AND path < CAST(?1 || x'30' AS BLOB))",
            (from, to),
        )?;
        change.commit()
    }

    /// Everything seen, as it was made.
    pub fn all(&self) -> rusqlite::Result<Vec<Making>> {
        let mut sources = self.0.prepare("SELECT path, block FROM source WHERE made = ?1 ORDER BY path")?;
        let path = |bytes: Vec<u8>| PathBuf::from(OsStr::from_bytes(&bytes));
        let mut found: Vec<Making> = self.0.prepare("SELECT path, block, by, at FROM made ORDER BY at, path")?
            .query_map([], |row| Ok(Making { path: path(row.get(0)?), block: row.get(1)?, by: row.get(2)?, at: row.get(3)?, from: Vec::new() }))?
            .collect::<rusqlite::Result<_>>()?;
        for making in &mut found {
            making.from = sources.query_map([making.path.as_os_str().as_bytes()], |row| Ok((path(row.get(0)?), row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        }
        Ok(found)
    }

    pub fn forget<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) -> rusqlite::Result<()> {
        let change = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for path in paths {
            change.prepare_cached("DELETE FROM made WHERE path = ?1")?.execute([path.as_os_str().as_bytes()])?;
        }
        change.commit()
    }
}

/// Now, in seconds since the epoch.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|since| i64::try_from(since.as_secs()).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_s_seen_follows_what_s_moved() {
        let scratch = crate::testutil::Scratch::new("seen");
        let mut seen = Seen::open(scratch.path()).expect("open");
        let making = |path: &str, from: &[&str]| Making { path: path.into(), block: format!("of {path}"), by: None, at: 1, from: from.iter().map(|from| (from.into(), format!("of {from}"))).collect() };
        seen.record(&[making("d/a", &["x"]), making("d/b", &["x", "y"]), making("dd", &["x"])]).expect("record");
        // Made again, it's from what it was last
        seen.record(&[making("d/a", &["z"])]).expect("record");
        seen.moved(Path::new("d"), Path::new("e/f")).expect("move");
        let shown = |seen: &Seen| seen.all().expect("all").into_iter().map(|making| (making.path.display().to_string(), making.from.len(), making.from[0].0.display().to_string())).collect::<Vec<_>>();
        assert_eq!(shown(&seen), [("dd".into(), 1, "x".into()), ("e/f/a".into(), 1, "z".into()), ("e/f/b".into(), 2, "x".into())]);
        // Saved over another, it's the one that's there
        seen.moved(Path::new("e/f/a"), Path::new("dd")).expect("move");
        assert_eq!(shown(&seen), [("dd".into(), 1, "z".into()), ("e/f/b".into(), 2, "x".into())]);
        seen.forget([Path::new("dd")]).expect("forget");
        assert_eq!(shown(&seen).len(), 1);
    }
}
