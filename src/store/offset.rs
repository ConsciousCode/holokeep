//! A store specialized for blocks which are byte ranges of larger files,
//! so a file's contents are stored once: as itself.
//!
//! A range is of a blob, a whole file named by its multihash (sha2-256 of
//! its bytes), which may be found in the repo's shards (see `ShardStore`)
//! or at external paths imported in place. The blob's multihash is the
//! range's identity, so a block is served from any copy of its blob.
//!
//! Offsets are never searched for. A block's bytes can't say where else
//! they're found, so this store only admits blocks put with a
//! `Provenance::FileRange`, which the importer gives each leaf as it reads
//! it. That provenance is trusted: within one executable, the importer has
//! just read those bytes from that range. A file's multihash isn't known
//! until all of it has been read, so its ranges are pending until the
//! sink importing it `settle`s them.
//!
//! External files belong to the user and may change. Each is recorded with
//! a fingerprint (size, mtime, inode) taken as it's imported, and a range
//! is only served while its file's fingerprint still matches; the router
//! re-hashes what it serves regardless. Kept files are the repo's own and
//! never change. A block is served from a kept file first, then whichever
//! external file is still unchanged.

use std::fs::{self, File};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::block::Block;
use crate::cid::{BaseCid, CidRef, RAW_CODEC};
use crate::dag::Provenance;
use crate::multihash::Multihash;

use super::shards::{is_part, part_of};
use super::{BlockIndex, BlockSource, BlockStore, Db, Error, Key, Put, Result, ShardStore, Store, query_keys};

const NAME: &str = "offset";

const SHA2_256: u64 = 0x12;

/// Keeps blocks as (blob, offset, length).
pub struct OffsetStore {
    db: Db,
    shards: Option<Rc<ShardStore>>,
}

/// What identifies a version of a file, short of hashing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    size: i64,
    /// Nanoseconds since the epoch.
    mtime: i64,
    inode: i64,
}

impl Fingerprint {
    fn of(meta: &fs::Metadata) -> Option<Self> {
        let mtime = meta.mtime().checked_mul(1_000_000_000)?.checked_add(meta.mtime_nsec())?;
        Some(Self {
            size: i64::try_from(meta.size()).ok()?,
            mtime,
            // Only ever compared, so the sign doesn't matter
            inode: meta.ino().cast_signed(),
        })
    }

    pub fn read(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().as_ref().and_then(Self::of)
    }
}

/// A file's multihash, from its leaves as they arrive in order.
pub struct Whole {
    hasher: Sha256,
    len: u64,
}

impl Default for Whole {
    fn default() -> Self {
        Self { hasher: Sha256::new(), len: 0 }
    }
}

impl Whole {
    /// Add the leaf at `offset`, which must follow the last.
    pub fn push(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        if offset != self.len {
            return Err(io::Error::other(format!("leaf at {offset} doesn't follow the {} bytes before it", self.len)));
        }
        self.hasher.update(data);
        self.len = self.len.saturating_add(crate::dag::len64(data));
        Ok(())
    }

    pub const fn len(&self) -> u64 { self.len }

    pub fn finish(self) -> Multihash<[u8; 32]> {
        Multihash::new(SHA2_256, self.hasher.finalize().into())
    }
}

/// Where a blob whose ranges are being settled is.
pub enum Location<'a> {
    /// At a path outside the repo, as of a fingerprint.
    External { path: &'a Path, fingerprint: Fingerprint },
    /// In the repo's shards.
    Kept,
}

/// Where a range's bytes may be read.
enum Place {
    External { path: PathBuf, fingerprint: Fingerprint },
    Kept(PathBuf),
}

impl Place {
    /// The bytes, or the error to give if there are none to be had: an
    /// external file has changed, or a kept one is gone.
    fn read(&self, offset: u64, len: usize) -> Result<std::result::Result<Vec<u8>, Error>> {
        let path = match self {
            Self::External { path, fingerprint } => {
                if Fingerprint::read(path) != Some(*fingerprint) {
                    return Ok(Err(Error::Stale(path.clone())));
                }
                path
            },
            Self::Kept(path) => path,
        };
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Err(Error::Missing(path.clone()))),
            Err(e) => return Err(e.into()),
        };
        let mut data = vec![0; len];
        file.read_exact_at(&mut data, offset)?;
        Ok(Ok(data))
    }
}

/// Whether a block's a range of a file that isn't in these shards, or is
/// somewhere else as well: each looked up, as `IN` would have every shard
/// file listed first, for each block a trim asks of.
pub(super) const HELD_ELSEWHERE: &str = "SELECT 1 FROM offset_ranges r WHERE r.block = ?1 AND (
     EXISTS (SELECT 1 FROM external_files e WHERE e.blob = r.blob)
     OR NOT EXISTS (SELECT 1 FROM shard_files s WHERE s.dir = ?2 AND s.blob = r.blob))";

fn path_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

/// Create the tables for offsets and the shards they index into.
pub(super) fn schema(db: &Db) -> Result<()> {
    db.conn().execute_batch(
        "-- Ranges of blobs, by the blob's multihash.
         CREATE TABLE IF NOT EXISTS offset_ranges (
             block INTEGER NOT NULL REFERENCES multihashes (id),
             blob INTEGER NOT NULL REFERENCES multihashes (id),
             offset INTEGER NOT NULL,
             len INTEGER NOT NULL,
             PRIMARY KEY (block, blob)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS offset_ranges_blob ON offset_ranges (blob);
         -- Paths a blob was imported in place from, as of when: whole, or
         -- from the repo's directory if in it, as a work directory is.
         CREATE TABLE IF NOT EXISTS external_files (
             blob INTEGER NOT NULL REFERENCES multihashes (id),
             path BLOB NOT NULL,
             size INTEGER NOT NULL,
             mtime INTEGER NOT NULL,
             inode INTEGER NOT NULL,
             PRIMARY KEY (blob, path)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS external_files_path ON external_files (path);
         -- Which UnixFS roots a blob imported in place is known to be,
         -- where its ranges don't say, as it has a block in it again.
         CREATE TABLE IF NOT EXISTS external_roots (
             blob INTEGER NOT NULL REFERENCES multihashes (id),
             root INTEGER NOT NULL REFERENCES multihashes (id),
             PRIMARY KEY (blob, root)
         ) WITHOUT ROWID;
         -- Sharded directories, by their labels as volumes.
         CREATE TABLE IF NOT EXISTS shard_dirs (
             id INTEGER PRIMARY KEY,
             label BLOB UNIQUE NOT NULL
         );
         -- What's in each sharded directory, so finding a blob needn't
         -- touch the filesystem. Rebuilt from the directory by a rescan.
         CREATE TABLE IF NOT EXISTS shard_files (
             dir INTEGER NOT NULL REFERENCES shard_dirs (id),
             blob INTEGER NOT NULL REFERENCES multihashes (id),
             shard TEXT NOT NULL,
             size INTEGER NOT NULL,
             PRIMARY KEY (dir, blob)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS shard_files_shard ON shard_files (dir, shard);
         -- Each shard's mtime when it was last listed, to catch up by.
         CREATE TABLE IF NOT EXISTS shard_mtimes (
             dir INTEGER NOT NULL REFERENCES shard_dirs (id),
             shard TEXT NOT NULL,
             mtime INTEGER NOT NULL,
             PRIMARY KEY (dir, shard)
         ) WITHOUT ROWID;
         -- What a shard's stamp's mtime was when what's cached of it last
         -- said all that's in it, as it was listed or as this node changed
         -- it, no one else having changed it since; and its directory's
         -- mtime as listed, and as this node's change left it: caught up
         -- with without listing it again while they're still so.
         DROP TABLE IF EXISTS shard_ours;
         CREATE TABLE IF NOT EXISTS shard_known (
             dir INTEGER NOT NULL REFERENCES shard_dirs (id),
             shard TEXT NOT NULL,
             stamp INTEGER NOT NULL,
             listed INTEGER NOT NULL,
             ours INTEGER,
             PRIMARY KEY (dir, shard)
         ) WITHOUT ROWID;
         -- Which UnixFS roots each kept file was imported as.
         CREATE TABLE IF NOT EXISTS shard_roots (
             blob INTEGER NOT NULL REFERENCES multihashes (id),
             root INTEGER NOT NULL REFERENCES multihashes (id),
             PRIMARY KEY (blob, root)
         ) WITHOUT ROWID;
         -- Ranges of a file whose multihash isn't known yet, by the path
         -- it's being imported from. Private to the connection.
         CREATE TEMP TABLE IF NOT EXISTS pending_ranges (
             path BLOB NOT NULL,
             offset INTEGER NOT NULL,
             block INTEGER NOT NULL,
             len INTEGER NOT NULL,
             PRIMARY KEY (path, offset)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

impl OffsetStore {
    /// An offset store for external files, and kept ones if there are
    /// shards to keep them in.
    pub fn open(db: Db, shards: Option<Rc<ShardStore>>) -> Result<Self> {
        schema(&db)?;
        Ok(Self { db, shards })
    }

    /// Whether any file's ranges are yet to be settled.
    pub fn is_pending(&self) -> Result<bool> {
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM temp.pending_ranges LIMIT 1")?.exists([])?)
    }

    /// The file imported from `path` has multihash `blob` and is `len`
    /// bytes long: its pending ranges are of that blob, which is at
    /// `location`. Returns how many ranges the blob has in all.
    pub fn settle(&self, path: &Path, blob: Key<'_>, len: u64, location: &Location<'_>) -> Result<u64> {
        let len = i64::try_from(len).map_err(|_| Error::Invalid { store: NAME, reason: "file too large".into() })?;
        let conn = self.db.conn();
        let beyond = conn
            .prepare_cached("SELECT 1 FROM temp.pending_ranges WHERE path = ?1 AND offset + len > ?2")?
            .exists(params![path_bytes(path), len])?;
        if beyond {
            // Discarded, so they can't be settled as part of anything else
            conn.prepare_cached("DELETE FROM temp.pending_ranges WHERE path = ?1")?.execute([path_bytes(path)])?;
            return Err(Error::Invalid { store: NAME, reason: format!("ranges beyond the end of {}", path.display()) });
        }
        self.db.atomically(|| {
            let blob_id = self.db.intern(blob)?;
            conn.prepare_cached(
                "INSERT OR IGNORE INTO offset_ranges (block, blob, offset, len)
                 SELECT block, ?2, offset, len FROM temp.pending_ranges WHERE path = ?1",
            )?
            .execute(params![path_bytes(path), blob_id])?;
            conn.prepare_cached("DELETE FROM temp.pending_ranges WHERE path = ?1")?.execute([path_bytes(path)])?;
            if let Location::External { path, fingerprint: fp } = *location {
                let path = fs::canonicalize(path)?;
                conn.prepare_cached(
                    "INSERT INTO external_files (blob, path, size, mtime, inode) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (blob, path) DO UPDATE SET size = ?3, mtime = ?4, inode = ?5",
                )?
                .execute(params![blob_id, self.db.path_to(&path), fp.size, fp.mtime, fp.inode])?;
            }
            let ranges: i64 = conn
                .prepare_cached("SELECT count(*) FROM offset_ranges WHERE blob = ?1")?
                .query_row([blob_id], |row| row.get(0))?;
            Ok(u64::try_from(ranges).unwrap_or_default())
        })
    }

    /// A kept blob's ranges, each a block, its offset and its length, as
    /// it's known to be already, read from wherever the blocks were.
    pub fn add_ranges(&self, blob: Key<'_>, ranges: &[(Multihash, u64, u64)]) -> Result<()> {
        let blob = self.db.intern(blob)?;
        let mut stmt = self.db.conn().prepare_cached("INSERT OR IGNORE INTO offset_ranges (block, blob, offset, len) VALUES (?1, ?2, ?3, ?4)")?;
        for (block, offset, len) in ranges {
            let (Ok(offset), Ok(len)) = (i64::try_from(*offset), i64::try_from(*len)) else {
                return Err(Error::Invalid { store: NAME, reason: "a range too far into its file".into() });
            };
            stmt.execute(params![self.db.intern(block.as_ref())?, blob, offset, len])?;
        }
        Ok(())
    }

    /// Everywhere a blob may be read, kept first.
    fn places(&self, blob: Key<'_>, kept: bool) -> Result<Vec<Place>> {
        let mut places = Vec::new();
        if kept && let Some(shards) = &self.shards {
            places.push(Place::Kept(shards.path(blob)));
        }
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT e.path, e.size, e.mtime, e.inode FROM multihashes m
             JOIN external_files e ON e.blob = m.id WHERE m.multihash = ?1",
        )?;
        let rows = stmt.query_map([blob.to_bytes()], |row| Ok(Place::External {
            path: self.db.path_at(&row.get::<_, Vec<u8>>(0)?),
            fingerprint: Fingerprint { size: row.get(1)?, mtime: row.get(2)?, inode: row.get(3)? },
        }))?;
        for place in rows {
            places.push(place?);
        }
        Ok(places)
    }

    /// Every range a block is kept as: the blob, whether it's kept, the
    /// offset and the length. Kept blobs come first.
    fn ranges(&self, key: Key<'_>) -> Result<Vec<(Multihash, bool, u64, usize)>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT b.multihash, s.blob IS NOT NULL, r.offset, r.len
             FROM multihashes m
             JOIN offset_ranges r ON r.block = m.id
             JOIN multihashes b ON b.id = r.blob
             LEFT JOIN shard_files s ON s.blob = r.blob AND s.dir = ?2
             WHERE m.multihash = ?1
             ORDER BY s.blob IS NULL",
        )?;
        let shards = self.shards.as_ref().map(|shards| shards.id());
        let rows = stmt.query_map(params![key.to_bytes(), shards], |row| Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, bool>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        )))?;
        let invalid = |what| Error::Invalid { store: NAME, reason: format!("negative {what}") };
        rows.map(|row| {
            let (blob, kept, offset, len) = row?;
            Ok((
                super::decode_key(NAME, &blob)?,
                kept,
                u64::try_from(offset).map_err(|_| invalid("offset"))?,
                usize::try_from(len).map_err(|_| invalid("length"))?,
            ))
        })
        .collect()
    }
}

/// A file imported in place, as recorded when it was.
#[derive(Debug, Clone)]
pub struct ExternalFile {
    pub blob: Multihash,
    pub path: PathBuf,
    fingerprint: Fingerprint,
}

impl ExternalFile {
    /// Whether the file's gone or changed since, by its fingerprint.
    pub fn changed(&self) -> bool {
        Fingerprint::read(&self.path) != Some(self.fingerprint)
    }
}

/// Noticing files imported in place which have gone or changed: the user's
/// to change, so what was imported from them may stop being here.
impl OffsetStore {
    /// Files imported in place, a random sample of them or all.
    pub fn external_files(&self, sample: Option<usize>) -> Result<Vec<ExternalFile>> {
        let limit = sample.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
        let order = if sample.is_some() { "ORDER BY random()" } else { "" };
        self.query_external(&format!("{order} LIMIT {limit}"), params![])
    }

    /// The files imported in place from a path, one for each version
    /// recorded.
    pub fn external_at(&self, path: &Path) -> Result<Vec<ExternalFile>> {
        self.query_external("AND e.path = ?1", params![self.db.path_to(path)])
    }

    /// The files imported in place from a path or from under it, as a
    /// directory, one for each version recorded.
    pub fn external_under(&self, path: &Path) -> Result<Vec<ExternalFile>> {
        let path = self.db.path_to(path);
        let under = [path, b"/"].concat();
        self.query_external(
            "AND (e.path = ?1 OR substr(e.path, 1, ?2) = ?3)",
            params![path, i64::try_from(under.len()).unwrap_or(i64::MAX), under],
        )
    }

    fn query_external(&self, tail: &str, args: impl rusqlite::Params) -> Result<Vec<ExternalFile>> {
        let sql = format!(
            "SELECT m.multihash, e.path, e.size, e.mtime, e.inode FROM external_files e
             JOIN multihashes m ON m.id = e.blob WHERE 1 {tail}"
        );
        let mut stmt = self.db.conn().prepare_cached(&sql)?;
        let rows = stmt.query_map(args, |row| Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            Fingerprint { size: row.get(2)?, mtime: row.get(3)?, inode: row.get(4)? },
        )))?;
        rows.map(|row| {
            let (blob, path, fingerprint) = row?;
            Ok(ExternalFile { blob: super::decode_key(NAME, &blob)?, path: self.db.path_at(&path), fingerprint })
        })
        .collect()
    }

    /// Files imported in place at or under `from`, moved to `to` as they
    /// are: recorded where they are now. Any that changed on the way are
    /// left to be noticed as changed. Returns how many moved.
    pub fn moved_external(&self, from: &Path, to: &Path) -> Result<usize> {
        let mut moved = 0usize;
        for file in self.external_under(from)? {
            let Ok(rest) = file.path.strip_prefix(from) else {
                continue;
            };
            let now = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            if Fingerprint::read(&now) != Some(file.fingerprint) {
                continue;
            }
            let Some(blob) = self.db.lookup(file.blob.as_ref())? else {
                continue;
            };
            self.db.conn()
                .prepare_cached("UPDATE OR REPLACE external_files SET path = ?3 WHERE blob = ?1 AND path = ?2")?
                .execute(params![blob, self.db.path_to(&file.path), self.db.path_to(&now)])?;
            moved = moved.saturating_add(1);
        }
        Ok(moved)
    }

    /// Whether a blob's whole somewhere other than at or under `path`: kept
    /// in the repo's shards, or imported in place elsewhere, unchanged.
    pub fn whole_elsewhere(&self, blob: Key<'_>, path: &Path) -> Result<bool> {
        let Some(id) = self.db.lookup(blob)? else {
            return Ok(false);
        };
        if let Some(shards) = &self.shards
            && self.db.conn().prepare_cached("SELECT 1 FROM shard_files WHERE dir = ?1 AND blob = ?2")?.exists([shards.id(), id])?
        {
            return Ok(true);
        }
        Ok(self.query_external("AND e.blob = ?1", [id])?.iter().any(|file| !file.path.starts_with(path) && !file.changed()))
    }

    /// A UnixFS file a blob of `size` bytes is all of: one whose leaves
    /// are the blob's ranges, found up the links from its first.
    pub fn file_root(&self, blob: Key<'_>, size: u64) -> Result<Option<Multihash>> {
        let Some(id) = self.db.lookup(blob)? else {
            return Ok(None);
        };
        let conn = self.db.conn();
        let candidates: Vec<(i64, Vec<u8>)> = conn
            .prepare_cached(
                "WITH RECURSIVE up(node) AS (
                     SELECT l.node FROM offset_ranges r JOIN unixfs_links l ON l.target = r.block AND l.idx = 0
                     WHERE r.blob = ?1 AND r.offset = 0
                     UNION SELECT l.node FROM up JOIN unixfs_links l ON l.target = up.node AND l.idx = 0
                 )
                 SELECT up.node, m.multihash FROM up
                 JOIN unixfs_nodes n ON n.block = up.node
                 JOIN multihashes m ON m.id = up.node
                 WHERE n.type = ?2 AND n.filesize = ?3",
            )?
            .query_map(params![id, i64::try_from(u64::from(crate::unixfs::DataType::File)).unwrap_or_default(), i64::try_from(size).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (node, multihash) in candidates {
            // Its leaves, those of its descendants without links, are
            // exactly the blob's ranges
            let fits: bool = conn
                .prepare_cached(
                    "WITH RECURSIVE down(block) AS (
                         SELECT ?1 UNION SELECT l.target FROM down JOIN unixfs_links l ON l.node = down.block
                     ),
                     leaves AS (SELECT block FROM down WHERE NOT EXISTS (SELECT 1 FROM unixfs_links l WHERE l.node = down.block)),
                     ranges AS (SELECT DISTINCT block FROM offset_ranges WHERE blob = ?2)
                     SELECT (SELECT count(*) FROM leaves) = (SELECT count(*) FROM ranges)
                         AND NOT EXISTS (SELECT 1 FROM leaves WHERE block NOT IN ranges)",
                )?
                .query_row(params![node, id], |row| row.get(0))?;
            if fits {
                return Ok(Some(super::decode_key(NAME, &multihash)?));
            }
        }
        Ok(None)
    }

    /// Whether a blob imported in place is known to be what's at `root`.
    pub fn is_rooted(&self, blob: Key<'_>, root: Key<'_>) -> Result<bool> {
        let (Some(blob), Some(root)) = (self.db.lookup(blob)?, self.db.lookup(root)?) else {
            return Ok(false);
        };
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM external_roots WHERE blob = ?1 AND root = ?2")?.exists([blob, root])?)
    }

    /// A blob imported in place, of `size` bytes, is what's at `root`:
    /// noted if its ranges don't cover it, as they'd say so themselves.
    pub fn note_root(&self, blob: Key<'_>, size: u64, root: Key<'_>) -> Result<()> {
        if self.is_rooted(blob, root)? {
            return Ok(());
        }
        let blob = self.db.intern(blob)?;
        let conn = self.db.conn();
        let ranged: i64 = conn.prepare_cached("SELECT coalesce(sum(len), 0) FROM offset_ranges WHERE blob = ?1")?.query_row([blob], |row| row.get(0))?;
        if u64::try_from(ranged).is_ok_and(|ranged| ranged < size) {
            conn.prepare_cached("INSERT OR IGNORE INTO external_roots (blob, root) VALUES (?1, ?2)")?.execute([blob, self.db.intern(root)?])?;
        }
        Ok(())
    }

    /// Forget a file imported in place, as it's gone or changed. Its
    /// ranges go too unless its blob's somewhere else still; returns the
    /// blocks no longer ranges of anything.
    pub fn forget_external(&self, file: &ExternalFile) -> Result<Vec<Multihash>> {
        let Some(blob) = self.db.lookup(file.blob.as_ref())? else {
            return Ok(Vec::new());
        };
        let conn = self.db.conn();
        conn.prepare_cached("DELETE FROM external_files WHERE blob = ?1 AND path = ?2")?.execute(params![blob, self.db.path_to(&file.path)])?;
        conn.prepare_cached("DELETE FROM external_roots WHERE blob = ?1 AND blob NOT IN (SELECT blob FROM external_files)")?.execute([blob])?;
        let elsewhere = conn.prepare_cached("SELECT 1 FROM external_files WHERE blob = ?1")?.exists([blob])?
            || self.shards.as_ref().is_some_and(|shards| {
                conn.prepare_cached("SELECT 1 FROM shard_files WHERE blob = ?1 AND dir = ?2")
                    .and_then(|mut stmt| stmt.exists(params![blob, shards.id()]))
                    .unwrap_or(true)
            });
        if elsewhere {
            return Ok(Vec::new());
        }
        let blocks: Vec<Vec<u8>> = conn
            .prepare_cached("DELETE FROM offset_ranges WHERE blob = ?1 RETURNING (SELECT multihash FROM multihashes WHERE id = block)")?
            .query_map([blob], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut lost = Vec::new();
        for block in blocks {
            let block = super::decode_key(NAME, &block)?;
            if !self.ranged(block.as_ref())? {
                lost.push(block);
            }
        }
        Ok(lost)
    }
}

impl OffsetStore {
    /// Forget the ranges of kept files that are gone, unknown to the
    /// shards and not where they'd be, returning the blocks that leaves
    /// no range of. A file's put in the shards before its ranges are
    /// recorded, so ranges with no file are of one let go of by mistake.
    pub fn forget_gone_kept(&self) -> Result<Vec<Multihash>> {
        let Some(shards) = &self.shards else {
            return Ok(Vec::new());
        };
        let conn = self.db.conn();
        let blobs: Vec<(super::Id, Vec<u8>)> = conn
            .prepare_cached(
                "SELECT DISTINCT r.blob, m.multihash FROM offset_ranges r JOIN multihashes m ON m.id = r.blob
                 WHERE r.blob NOT IN (SELECT blob FROM external_files)
                     AND r.blob NOT IN (SELECT blob FROM shard_files WHERE dir = ?1)",
            )?
            .query_map([shards.id()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut lost = Vec::new();
        for (blob, multihash) in blobs {
            // Unknown to the shards, which may not have caught up, so looked for
            if shards.path(super::decode_key(NAME, &multihash)?.as_ref()).exists() {
                continue;
            }
            let blocks: Vec<Vec<u8>> = conn
                .prepare_cached("DELETE FROM offset_ranges WHERE blob = ?1 RETURNING (SELECT multihash FROM multihashes WHERE id = block)")?
                .query_map([blob], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            conn.prepare_cached("DELETE FROM shard_roots WHERE blob = ?1")?.execute([blob])?;
            for block in blocks {
                let block = super::decode_key(NAME, &block)?;
                if !self.ranged(block.as_ref())? {
                    lost.push(block);
                }
            }
        }
        Ok(lost)
    }
}

/// Letting go of kept files' leaves. What's left of a file one goes from
/// is a part, holes where its ranges were (see `shards`); or where the
/// filesystem makes none, the catalog moves what's left out to be blocks
/// of their own, and the kept file goes.
impl OffsetStore {
    /// Whether a block is only ranges of files the repo keeps, which it
    /// can let go of, rather than of files the user's imported in place.
    pub fn only_kept(&self, key: Key<'_>) -> Result<bool> {
        let Some(shards) = &self.shards else {
            return Ok(false);
        };
        let Some(id) = self.db.lookup(key)? else {
            return Ok(false);
        };
        let conn = self.db.conn();
        let ranged = conn.prepare_cached("SELECT 1 FROM offset_ranges WHERE block = ?1")?.exists([id])?;
        let elsewhere = conn
            .prepare_cached(HELD_ELSEWHERE)?
            .exists(params![id, shards.id()])?;
        Ok(ranged && !elsewhere)
    }

    /// The kept files a block is a range of.
    pub fn kept_blobs(&self, key: Key<'_>) -> Result<Vec<Multihash>> {
        let Some(shards) = &self.shards else {
            return Ok(Vec::new());
        };
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT b.multihash FROM multihashes m
             JOIN offset_ranges r ON r.block = m.id
             JOIN multihashes b ON b.id = r.blob
             JOIN shard_files s ON s.blob = r.blob AND s.dir = ?2
             WHERE m.multihash = ?1",
        )?;
        let rows = stmt.query_map(params![key.to_bytes(), shards.id()], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|bytes| super::decode_key(NAME, &bytes?)).collect()
    }

    /// A blob's ranges, by where each starts in it: the block, its offset
    /// and its length. A block found at two places in the blob is a range
    /// once, at the first.
    pub fn ranges_in_order(&self, blob: Key<'_>) -> Result<Vec<(Multihash, u64, u64)>> {
        let Some(id) = self.db.lookup(blob)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT m.multihash, r.offset, r.len FROM offset_ranges r JOIN multihashes m ON m.id = r.block
             WHERE r.blob = ?1 ORDER BY r.offset",
        )?;
        let rows = stmt.query_map([id], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)))?;
        rows.map(|row| {
            let (block, offset, len) = row?;
            let (Ok(offset), Ok(len)) = (u64::try_from(offset), u64::try_from(len)) else {
                return Err(Error::Invalid { store: NAME, reason: "a range at a negative offset".into() });
            };
            Ok((super::decode_key(NAME, &block)?, offset, len))
        })
        .collect()
    }

    /// The blocks a blob's ranges are, and whether each is a range of
    /// any other blob too.
    pub fn ranges_of(&self, blob: Key<'_>) -> Result<Vec<(Multihash, bool)>> {
        let Some(id) = self.db.lookup(blob)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT m.multihash, EXISTS (SELECT 1 FROM offset_ranges o WHERE o.block = r.block AND o.blob != r.blob)
             FROM offset_ranges r JOIN multihashes m ON m.id = r.block
             WHERE r.blob = ?1 ORDER BY r.offset",
        )?;
        let rows = stmt.query_map([id], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, bool>(1)?)))?;
        rows.map(|row| {
            let (block, elsewhere) = row?;
            Ok((super::decode_key(NAME, &block)?, elsewhere))
        })
        .collect()
    }

    /// Whether a block is still a range of anything.
    pub fn ranged(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached("SELECT 1 FROM multihashes m JOIN offset_ranges r ON r.block = m.id WHERE m.multihash = ?1")?
            .exists([key.to_bytes()])?)
    }

    /// Keep only a part of a kept file: all but these of its ranges.
    /// Returns the part's name, and the bytes let go of, whose space is
    /// `make_holes`'s to take once this is committed.
    pub fn keep_part(&self, blob: Key<'_>, going: &[Multihash]) -> Result<(Multihash, u64)> {
        let (Some(shards), Some(id)) = (&self.shards, self.db.lookup(blob)?) else {
            return Err(Error::UnknownStore("flatfs".into()));
        };
        let conn = self.db.conn();
        let was = shards.size_of(blob)?.unwrap_or_default();
        let mut forget = conn.prepare_cached("DELETE FROM offset_ranges WHERE block = (SELECT id FROM multihashes WHERE multihash = ?1) AND blob = ?2")?;
        for block in going {
            forget.execute(params![block.to_bytes(), id])?;
        }
        let part = part_of(blob)?;
        let to = self.db.intern(part.as_ref())?;
        if to != id {
            conn.prepare_cached("UPDATE OR REPLACE offset_ranges SET blob = ?2 WHERE blob = ?1")?.execute([id, to])?;
            conn.prepare_cached("DELETE FROM shard_roots WHERE blob = ?1")?.execute([id])?;
        }
        let left: i64 = conn.prepare_cached("SELECT coalesce(sum(len), 0) FROM offset_ranges WHERE blob = ?1")?.query_row([to], |row| row.get(0))?;
        let left = u64::try_from(left).unwrap_or_default();
        shards.set_apart(blob, part.as_ref(), left)?;
        Ok((part, was.saturating_sub(left)))
    }

    /// Take the space of what was let go of from a part of a kept file.
    pub fn make_holes(&self, blob: Key<'_>, part: Key<'_>) -> Result<()> {
        let ranges = self.ranges_in_order(part)?;
        self.shards.as_ref().map_or(Ok(()), |shards| shards.make_holes(blob, part, ranges.into_iter().map(|(_, offset, len)| (offset, len))))
    }

    /// The parts of kept files a block's a range of, if that's all it is.
    pub fn only_parts(&self, key: Key<'_>) -> Result<Option<Vec<Multihash>>> {
        if !self.only_kept(key)? {
            return Ok(None);
        }
        Ok(Some(self.kept_blobs(key)?).filter(|blobs| blobs.iter().all(|blob| is_part(blob.as_ref()))))
    }

    /// Forget a kept file: its ranges, the roots it was imported as, and
    /// the file. Returns its size.
    pub fn unkeep(&self, blob: Key<'_>) -> Result<u64> {
        let (Some(shards), Some(id)) = (&self.shards, self.db.lookup(blob)?) else {
            return Ok(0);
        };
        let conn = self.db.conn();
        let size: Option<i64> = conn
            .prepare_cached("SELECT size FROM shard_files WHERE dir = ?1 AND blob = ?2")?
            .query_row(params![shards.id(), id], |row| row.get(0))
            .optional()?;
        conn.prepare_cached("DELETE FROM offset_ranges WHERE blob = ?1")?.execute([id])?;
        conn.prepare_cached("DELETE FROM shard_roots WHERE blob = ?1")?.execute([id])?;
        shards.forget(blob)?;
        Ok(size.map_or(0, |size| u64::try_from(size).unwrap_or_default()))
    }
}

impl Store for OffsetStore {
    fn name(&self) -> &'static str { NAME }
}

impl BlockIndex for OffsetStore {
    /// Whether the block is recorded here, though its files may since have
    /// changed.
    fn has(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM multihashes m JOIN offset_ranges r ON r.block = m.id WHERE m.multihash = ?1 LIMIT 1",
            )?
            .query_row([key.to_bytes()], |_| Ok(()))
            .optional()?
            .is_some())
    }

    fn keys(&self) -> Result<Vec<Multihash>> {
        query_keys(
            &self.db,
            NAME,
            "SELECT m.multihash FROM multihashes m WHERE m.id IN (SELECT block FROM offset_ranges)",
        )
    }
}

impl BlockSource for OffsetStore {
    /// The block from whichever of its blobs' copies is readable, or why
    /// the first can't be read if none are.
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> {
        let mut first = None;
        // Looked up again if it wasn't there, as another process may have
        // made a part of its file between finding it and opening it
        for _ in 0..2 {
            for (blob, kept, offset, len) in self.ranges(key)? {
                for place in self.places(blob.as_ref(), kept)? {
                    match place.read(offset, len)? {
                        Ok(data) => return Ok(Some(data)),
                        Err(e) => { first.get_or_insert(e); },
                    }
                }
            }
            if first.is_none() {
                break;
            }
        }
        first.map_or(Ok(None), Err)
    }
}

impl BlockStore for OffsetStore {
    /// Without provenance there's nowhere to keep a block.
    fn put(&self, _block: &Block) -> Result<Put> {
        Ok(Put::Declined)
    }

    /// Admitted as pending, until the sink importing its file settles it.
    fn put_from(&self, block: &Block, provenance: Provenance<'_>) -> Result<Put> {
        let Provenance::FileRange { path, offset } = provenance else {
            return Ok(Put::Declined);
        };
        // Only raw blocks are their file's bytes unwrapped
        if block.cid().codec() != RAW_CODEC {
            return Ok(Put::Declined);
        }
        let len = crate::dag::len64(block.data());
        let (Ok(offset), Ok(len)) = (i64::try_from(offset), i64::try_from(len)) else {
            return Ok(Put::Declined);
        };
        let id = self.db.intern(block.cid().multihash())?;
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO temp.pending_ranges (path, offset, block, len) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![path_bytes(path), offset, id, len])?;
        Ok(Put::Stored)
    }
}
