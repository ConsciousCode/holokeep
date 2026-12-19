//! The words of the soup's text files, to find them by.
//!
//! They're kept in a file of their own beside the catalog, `words.db`, as
//! an index can be made again from what it's of, and writing it mustn't
//! keep the catalog from being written. Deleting it loses nothing: the node
//! makes it again.
//!
//! It keeps where in a file each word is, but not the text: a third of the
//! text's size. Without where, `SQLite` can't tell how often a word's in a
//! file, so it ranks all that have it alike.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _};

use super::claims::LIVE;
use super::{Catalog, Result};
use crate::cid::{Cid as _, CidRef as _};
use crate::model::Link;

/// The index's file, in the repo.
const FILE: &str = "words.db";

/// What the index is laid out as: one made otherwise is made again.
const LAYOUT: i64 = 1;

/// What's in the catalog: files that have come in and are yet to be read in
/// the background (`tags::reading`), each with its CID's prefix.
pub const UNREAD: &str = "
    CREATE TABLE IF NOT EXISTS unread (
        file INTEGER PRIMARY KEY REFERENCES multihashes (id),
        prefix BLOB NOT NULL
    );
";

/// The tag of a file that reads as text, whatever its type.
pub const TEXT: &str = "mime:text/*";

/// An index of words, by the multihashes of the files that have them.
pub struct Words(Connection);

impl Words {
    /// A repo's index, made if there's none.
    pub fn open(repo: &Path) -> Result<Self> {
        let conn = Connection::open(repo.join(FILE))?;
        conn.busy_timeout(super::WRITER_WAIT)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        if conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? != LAYOUT {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE;
                 DROP TABLE IF EXISTS files;
                 DROP TABLE IF EXISTS words;
                 CREATE TABLE files (id INTEGER PRIMARY KEY, multihash BLOB UNIQUE NOT NULL);
                 CREATE VIRTUAL TABLE words USING fts5 (text, content = '', contentless_delete = 1);
                 PRAGMA user_version = {LAYOUT};
                 COMMIT;"
            ))?;
        }
        Ok(Self(conn))
    }

    /// Index files by their text, in place of what was said of them.
    pub fn add(&mut self, files: &[(&Link, &[u8])]) -> Result<()> {
        let change = self.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (file, text) in files {
            let key = file.multihash().to_bytes();
            change.prepare_cached("INSERT OR IGNORE INTO files (multihash) VALUES (?1)")?.execute([&key])?;
            let id: i64 = change.prepare_cached("SELECT id FROM files WHERE multihash = ?1")?.query_row([&key], |row| row.get(0))?;
            change.prepare_cached("INSERT OR REPLACE INTO words (rowid, text) VALUES (?1, ?2)")?.execute((id, String::from_utf8_lossy(text)))?;
        }
        Ok(change.commit()?)
    }

    /// Let go of files' words.
    pub fn forget<'a>(&mut self, files: impl IntoIterator<Item = &'a Vec<u8>>) -> Result<()> {
        let change = self.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for key in files {
            let id: Option<i64> = change.prepare_cached("DELETE FROM files WHERE multihash = ?1 RETURNING id")?.query_row([key], |row| row.get(0)).optional()?;
            if let Some(id) = id {
                change.prepare_cached("DELETE FROM words WHERE rowid = ?1")?.execute([id])?;
            }
        }
        Ok(change.commit()?)
    }

    /// The files it has, by multihash.
    pub fn files(&self) -> Result<HashSet<Vec<u8>>> {
        let mut stmt = self.0.prepare_cached("SELECT multihash FROM files")?;
        Ok(stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// The `most` files that have every one of these most of all, best
    /// first, by multihash. One of several words is those words in a row.
    pub fn with_all(&self, words: &[String], most: usize) -> Result<Vec<Vec<u8>>> {
        // Quoted, so none's an operator, with no more in it than the index
        // has: words, split by whatever's neither letter nor digit
        let asked: Vec<String> = words.iter()
            .map(|word| word.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" "))
            .filter(|words| !words.is_empty())
            .map(|words| format!("\"{words}\""))
            .collect();
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.0.prepare_cached("SELECT f.multihash FROM words JOIN files f ON f.id = words.rowid WHERE words MATCH ?1 ORDER BY words.rank LIMIT ?2")?;
        Ok(stmt.query_map((asked.join(" AND "), i64::try_from(most).unwrap_or(i64::MAX)), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
}

impl Catalog {
    /// The index of this repo's words: none for one that's in memory alone.
    pub fn words(&self) -> Result<Option<Words>> {
        self.db.0.dirs.first().map(|repo| Words::open(repo)).transpose()
    }

    /// The text files held here that an index hasn't, and what it has that
    /// it shouldn't.
    ///
    /// That's what's no longer tagged as text, or is neither here nor in
    /// any directory here. One that's only been trimmed away keeps its
    /// words, so it's found still.
    pub fn words_behind(&self, words: &Words) -> Result<(Vec<Link>, Vec<Vec<u8>>)> {
        let mut extra = words.files()?;
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "SELECT DISTINCT t.prefix, m.multihash, EXISTS (SELECT 1 FROM blocks b WHERE b.block = m.id)
             FROM multihashes i
             JOIN group_claims g ON g.into_ = i.id
             JOIN claims c ON c.id = g.id
             JOIN claim_targets t ON t.claim = c.id
             JOIN multihashes m ON m.id = t.target
             WHERE i.multihash = ?1 AND {LIVE}
             AND (EXISTS (SELECT 1 FROM blocks b WHERE b.block = m.id) OR EXISTS (SELECT 1 FROM unixfs_links l WHERE l.target = m.id))"
        ))?;
        let Some(text) = crate::claim::tag(TEXT) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let mut missing = Vec::new();
        let mut rows = stmt.query([text.multihash().to_bytes()])?;
        while let Some(row) = rows.next()? {
            let (prefix, multihash, here): (Vec<u8>, Vec<u8>, bool) = (row.get(0)?, row.get(1)?, row.get(2)?);
            if !extra.remove(&multihash) && here
                && let Ok(file) = Link::decode(&[prefix, multihash].concat())
            {
                missing.push(file);
            }
        }
        Ok((missing, extra.into_iter().collect()))
    }

    /// Note a file as new here, for the node to read in its own time.
    pub fn note_unread(&self, file: &Link) -> Result<()> {
        let id = self.db.intern(file.multihash())?;
        let bytes = file.to_bytes();
        let prefix = bytes.get(..bytes.len().saturating_sub(file.multihash().to_bytes().len())).unwrap_or_default();
        self.db.conn().prepare_cached("INSERT OR IGNORE INTO unread (file, prefix) VALUES (?1, ?2)")?.execute((id, prefix))?;
        Ok(())
    }

    /// The `most` files noted longest ago that are yet to be read.
    pub fn unread(&self, most: usize) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached("SELECT u.prefix, m.multihash FROM unread u JOIN multihashes m ON m.id = u.file ORDER BY u.file LIMIT ?1")?;
        let rows = stmt.query_map([i64::try_from(most).unwrap_or(i64::MAX)], |row| Ok([row.get::<_, Vec<u8>>(0)?, row.get(1)?].concat()))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.iter().filter_map(|cid| Link::decode(cid).ok()).collect())
    }

    /// Note a file as read.
    pub fn note_read(&self, file: &Link) -> Result<()> {
        self.db.conn().prepare_cached("DELETE FROM unread WHERE file = (SELECT id FROM multihashes WHERE multihash = ?1)")?.execute([file.multihash().to_bytes()])?;
        Ok(())
    }
}
