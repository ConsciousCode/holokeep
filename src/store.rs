//! Blockstores: where blocks are kept and how they're represented.
//!
//! Stores are specialized. Each may restrict which blocks it admits and
//! represent them however suits their structure, so long as it can
//! manifest every block it admits byte-for-byte. A generic store accepts
//! anything; a specialized one declines what it can't represent. The
//! `Catalog` offers each block to its stores from most to least
//! specialized and remembers which one took it.
//!
//! Capabilities are separate traits so a store implements only what it
//! can: a read-only archive has no `BlockStore`, an index has no blocks.
//! Every store is keyed by multihash, the block's identity; the CID's
//! version and codec are a claim about how to read it.
//!
//! Within one database, multihashes are interned: `multihashes` holds each
//! one once, and every other table refers to it by integer id, whether or
//! not the block itself is present. Ids mean nothing outside their
//! database, so they never cross the traits, which take multihash bytes;
//! each database pays for its own copy, and the multihash is the
//! interchange format between them.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusqlite::{Connection, OptionalExtension, params};

use crate::block::{Block, IDENTITY};
use crate::claim::{Claim, Group, Tomb};
use crate::cid::{BaseCid, Cid, CidRef, CidVersion, Cidv1};
use crate::dag::{BlockSink, DagLink, Provenance};
use crate::model::Link;
use crate::multihash::Multihash;

mod attrs;
pub use attrs::Late;
mod claims;
mod compact;
mod delta;
mod derives;
pub mod find;
mod git;
mod ipld;
pub mod merge;
pub mod names;
mod offset;
pub mod catching_up;
pub mod copying_here;
pub mod rehome;
mod room;
pub mod overlay;
mod raw;
mod shards;
pub mod short;
mod unixfs;
pub mod uses;
mod volume;
pub mod words;

pub use claims::{Account, ClaimStore, Pin, Signed};
pub use delta::DeltaStore;
pub use ipld::IpldStore;
pub use offset::{ExternalFile, OffsetStore};
use offset::{Fingerprint, Location, Whole};
pub use raw::RawStore;
pub use shards::{ShardStore, Writer, Wrote};
pub use unixfs::UnixfsStore;
pub use compact::{Compact, Compaction, Outcome, Space};
pub use rehome::Rehomed;
pub use room::{Capacities, Filesystem, Loading, Placed, Upload, Uploaded};
pub use git::GitDeltas;
pub use volume::{Volume, tolerance};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),

    #[error(transparent)]
    Io(#[from] io::Error),

    /// A store returned bytes which don't hash to the block's CID.
    #[error("block {0} is corrupt: its bytes don't match its CID")]
    Corrupt(String),

    /// No store would take a block.
    #[error("no store admits block {0}")]
    Unplaced(String),

    /// The index names a store which isn't configured.
    #[error("block is in store {0:?}, which isn't configured")]
    UnknownStore(String),

    /// A block is kept as part of a file which has changed or gone.
    #[error("block is kept in {}, which has changed since it was added", .0.display())]
    Stale(PathBuf),

    /// A block is kept as part of a file in the repo which is gone.
    #[error("block is kept in {}, which is missing", .0.display())]
    Missing(PathBuf),

    /// A volume can't be added as asked.
    #[error("{0}")]
    Volume(String),

    /// A volume's directory is gone, as its drive or mount is.
    #[error("the volume at {} is missing, as if its drive or mount is gone", .0.display())]
    VolumeGone(PathBuf),

    /// A block is only on volumes which aren't attached.
    #[error("block {0} is only on volumes which aren't attached")]
    Unattached(String),

    /// Claims were asked for of a router with no claim store.
    #[error("this repo keeps no claims")]
    NoClaims,

    /// The user, or its root key, isn't as asked.
    #[error("{0}")]
    User(String),

    /// A multihash too long to keep; see `MAX_DIGEST_LEN`.
    #[error("multihash digest of {0} bytes is too long to keep")]
    Oversized(usize),

    /// Data in a store which can't be right.
    #[error("invalid data in store {store}: {reason}")]
    Invalid { store: &'static str, reason: String },

    /// The database was made over by a newer build, as [`SCHEMA`] says.
    #[error("a newer hk has opened this repo, with schema {0}, and this one knows up to {SCHEMA}: use that one, or upgrade")]
    Newer(i64),
}

impl Error {
    /// Whether it failed only since something else was writing: it's worth
    /// trying again later.
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Db(e) if is_busy(e))
    }
}

/// Whether a database failed only since something else was writing.
pub const fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(failure, _) if matches!(failure.code, rusqlite::ErrorCode::DatabaseBusy))
}

pub type Result<T> = std::result::Result<T, Error>;

/// What blocks are keyed by: their multihash.
pub type Key<'a> = Multihash<&'a [u8]>;

/// An interned multihash, meaningful only within its database.
pub type Id = i64;

/// The longest digest a database will intern. IPIP-0512 caps identity
/// multihashes at 128 bytes, and no real hash function comes close.
pub const MAX_DIGEST_LEN: usize = 128;

/// What a store did with a block it was offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    /// It has the block now, whether or not it did before.
    Stored,
    /// It can't represent this block; offer it elsewhere.
    Declined,
}

/// Knows which blocks a store has.
pub trait BlockIndex {
    fn has(&self, key: Key<'_>) -> Result<bool>;

    /// Every block's multihash.
    fn keys(&self) -> Result<Vec<Multihash>>;
}

/// Provides blocks' bytes.
pub trait BlockSource {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>>;
}

/// Accepts blocks, or declines them.
pub trait BlockStore {
    fn put(&self, block: &Block) -> Result<Put>;

    /// Put a block along with where its bytes came from, for stores which
    /// can make use of it.
    fn put_from(&self, block: &Block, provenance: Provenance<'_>) -> Result<Put> {
        let _ = provenance;
        self.put(block)
    }

    /// Put several blocks, each as `put` would, as fast as the store can:
    /// one at a time, unless it can do better.
    fn put_many(&self, blocks: &[&Block]) -> Vec<Result<Put>> {
        blocks.iter().map(|block| self.put(block)).collect()
    }

    /// Settle what can be of putting a block without writing it, as it's
    /// declined or had: none if it's for its `writer` to write. A store
    /// with no writer puts it now.
    fn to_write(&self, block: &Block) -> Result<Option<Put>> {
        self.put(block).map(Some)
    }

    /// What writes blocks into it from another thread, for a store where
    /// most of writing one is waiting, as on a remote volume: none for one
    /// that's quick.
    fn writer(&self) -> Option<Writer> {
        None
    }

    /// Record a block its writer wrote.
    fn wrote(&self, block: &Block, wrote: Wrote) -> Result<Put> {
        let _ = wrote;
        Err(Error::Unplaced(block.cid().to_string()))
    }
}

/// Knows which blocks link to a block.
pub trait RefIndex {
    /// The multihashes of blocks with a link to this multihash, under any
    /// CID.
    fn backrefs(&self, key: Key<'_>) -> Result<Vec<Multihash>>;

    /// The names directories link this multihash by, under any CID, and
    /// how many links have each: none, for a store that keeps no names.
    fn link_names(&self, key: Key<'_>) -> Result<Vec<(Vec<u8>, u64)>> {
        let _ = key;
        Ok(Vec::new())
    }
}

/// Blocks a store gained and lost without being told, such as by another
/// node writing to a shared volume.
#[derive(Debug, Default)]
pub struct Changes {
    pub added: Vec<Multihash>,
    pub removed: Vec<Multihash>,
}

/// A store a `Catalog` can place blocks in.
pub trait Store: BlockIndex + BlockSource + BlockStore {
    /// A stable name for its form, recorded in the catalog's index.
    fn name(&self) -> &'static str;

    /// The store's own index of its blocks' links, if it keeps one. A
    /// catalog indexes the links of blocks in stores which don't.
    fn refs(&self) -> Option<&dyn RefIndex> {
        None
    }

    /// Bring whatever the store caches up to date with what it holds,
    /// cheaply, handing `take` what changed, each part inside the
    /// transaction that records it. Only stores others can write to
    /// change without being told.
    fn catch_up(&self, take: &mut dyn FnMut(Changes) -> Result<()>) -> Result<()> {
        let _ = take;
        Ok(())
    }

    /// Rebuild whatever the store caches from what it holds, however long
    /// that takes.
    fn rescan(&self) -> Result<()> {
        Ok(())
    }

    /// A block's size, if the store knows it without reading it.
    fn size_of(&self, key: Key<'_>) -> Result<Option<u64>> {
        let _ = key;
        Ok(None)
    }

    /// Whether a block's kept as a delta on another.
    fn is_delta(&self, key: Key<'_>) -> Result<bool> {
        let _ = key;
        Ok(false)
    }

    /// Let a block go, returning how many bytes that frees, or None if
    /// this store can't let it go by itself, such as a range of a file
    /// other blocks are ranges of too.
    fn remove(&self, key: Key<'_>) -> Result<Option<u64>> {
        let _ = key;
        Ok(None)
    }
}

//--------------//
//-[ Database ]-//
//--------------//

/// Which tables and views a repo's database has, as this build makes
/// them, kept in its `user_version`.
///
/// Each change to them raises it. A build finding it higher won't open the database, since
/// making it over as it knows it, its views say, would break what the newer
/// build reads them with, where that's still running. Raise it with any
/// change to them (and make a repo fixture, `scripts/make-repo-fixture.sh`).
pub const SCHEMA: i64 = 30;

/// What a holder reaches, and so on down, in bytes and blocks (see
/// `Catalog::reach_size`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReachSize {
    /// The bytes of what's here.
    pub here: u64,
    /// The bytes of what isn't, and what's below it, as links say.
    pub linked: u64,
    /// How many blocks are here.
    pub blocks: u64,
    /// How many aren't, that no link says the size of.
    pub unknown: u64,
}

/// The holders below one, `?1` by its multihash, itself among them, as
/// `down (h)`.
const DOWN: &str = "RECURSIVE down (h) AS (
     SELECT id FROM multihashes WHERE multihash = ?1
     UNION SELECT e.child FROM kept_edges e JOIN down ON e.holder = down.h
 )";

/// How long a write waits for another writer, by default, before failing
/// as busy.
pub const WRITER_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a big import holds the write lock before letting others have it.
/// A second, as that's how long the daemon waits, so it gets its turn.
const BREATHE_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a big import leaves the write lock free. A writer waiting for it
/// looks again every 100 ms at the slowest, as `SQLite` waits.
const BREATH: std::time::Duration = std::time::Duration::from_millis(110);

/// How long a big import that's taken a breath waits for the write lock back,
/// as after all that work it's not to fail for another's being big too.
const BREATHING_WAIT: std::time::Duration = std::time::Duration::from_mins(10);

/// How often what's lost is asked for anyway, as it's read: a copy may have
/// turned up where no one's said so.
const ASK_FOR_LOST: std::time::Duration = std::time::Duration::from_hours(1);

/// How long catching up as a catalog's opened waits for another writer,
/// before leaving it for next time.
const CATCH_UP_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// The biggest block found on a volume that's read to see if it's a claim:
/// claims are a few hundred bytes, leaves up to a megabyte, so this spares
/// reading every leaf another node writes to a shared volume.
const FOUND_CLAIM_MAX: u64 = 64 * 1024;

/// How many blocks a copy to a volume puts at a time, for a store that
/// writes several at once: a few times as many as it does (8, for flatfs),
/// so a slow one holds the rest up seldom, and some tens of MiB.
const COPY_BATCH: usize = 32;

/// A shared `SQLite` connection, so stores in the same file can share a
/// transaction.
#[derive(Clone)]
pub struct Db(Rc<Opened>);

/// A connection, and the directory its file's in, as it was opened by and
/// as it is with no links followed to it: none for one in memory.
struct Opened {
    conn: Connection,
    dirs: Vec<PathBuf>,
    /// How long it waits for another's write lock, in ms: see `set_wait`.
    wait: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// How many prepared statements a connection keeps, by their SQL, for
/// `prepare_cached`: room for every one hk has (some 400 places, a few
/// made per table or volume), so none is pushed out by the rest and made
/// again. rusqlite keeps 16, enough for an app with little SQL; a daemon
/// going round audits, trims and members' asks uses dozens in turn, and
/// past 16 each pushes out one it'll want again. Each is a few KiB.
const STATEMENTS_KEPT: usize = 1024;

/// Before `SQLite`'s first connection: no count of all it allocates,
/// which every allocation, on any connection, would take one lock for,
/// so a mount's threads, each with its own, would wait on each other.
fn millis(wait: std::time::Duration) -> u64 {
    u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)
}

fn configure() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: every connection's opened through `Db`, after this, so
        // nothing else is using SQLite yet; if something did open one
        // first, it's refused, harmlessly, as SQLite's started
        unsafe {
            rusqlite::ffi::sqlite3_config(rusqlite::ffi::SQLITE_CONFIG_MEMSTATUS, 0);
        }
    });
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        configure();
        let conn = Connection::open(path)?;
        let given = path.parent().map(Path::to_path_buf);
        let real = std::fs::canonicalize(path).ok().and_then(|path| path.parent().map(Path::to_path_buf));
        Self::init(conn, given.into_iter().chain(real).collect(), Some(path.to_owned()))
    }

    /// A private in-memory database, for tests.
    #[cfg(test)]
    pub fn memory() -> Result<Self> {
        configure();
        Self::init(Connection::open_in_memory()?, Vec::new(), None)
    }

    fn init(mut conn: Connection, dirs: Vec<PathBuf>, path: Option<PathBuf>) -> Result<Self> {
        // Plans that don't hang on what's bound: else a statement whose plan
        // might is compiled again each time it's taken from the cache, which
        // clears its bindings, and the claims' are big
        conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
        conn.set_prepared_statement_cache_capacity(STATEMENTS_KEPT);
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             -- What a big write grew the WAL to is given back once it's
             -- checkpointed, not kept for ever
             PRAGMA journal_size_limit = 67108864;
             -- Every multihash the database knows of, present or not. The
             -- default foreign key action (NO ACTION) means one can't be
             -- deleted while anything refers to it, so ids are never
             -- reused under a reference.
             CREATE TABLE IF NOT EXISTS multihashes (
                 id INTEGER PRIMARY KEY,
                 multihash BLOB UNIQUE NOT NULL
             );
             -- By the end, as a short name has it (`short`)
             CREATE INDEX IF NOT EXISTS multihashes_end ON multihashes (substr(multihash, -7));",
        )?;
        // Waits as `busy_timeout` would, saying who it waited on, if long
        let wait = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(millis(WRITER_WAIT)));
        conn.busy_handler(Some(crate::doing::waiting(std::sync::Arc::clone(&wait), path)))?;
        let schema: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if schema > SCHEMA {
            return Err(Error::Newer(schema));
        }
        if schema < SCHEMA {
            conn.pragma_update(None, "user_version", SCHEMA)?;
        }
        Ok(Self(Rc::new(Opened { conn, dirs, wait })))
    }

    pub fn conn(&self) -> &Connection {
        &self.0.conn
    }

    /// How long it waits for another's write lock from now on, as
    /// `busy_timeout` would set, which would clear what says who's waited on.
    pub fn set_wait(&self, wait: std::time::Duration) {
        self.0.wait.store(millis(wait), std::sync::atomic::Ordering::Relaxed);
    }

    /// How long it waits for another's write lock.
    pub fn wait(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.0.wait.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// A path as it's recorded: one in the database's own directory, such
    /// as a file in the repo's `work/`, from there, so it's still right
    /// once the repo's been moved; any other as it is.
    pub(crate) fn path_to<'a>(&self, path: &'a Path) -> &'a [u8] {
        path_bytes(self.0.dirs.iter().find_map(|dir| path.strip_prefix(dir).ok()).unwrap_or(path))
    }

    /// Where a path that `path_to` recorded is now.
    pub(crate) fn path_at(&self, recorded: &[u8]) -> PathBuf {
        let path = path_from(recorded);
        match self.0.dirs.first() {
            Some(dir) if path.is_relative() => dir.join(path),
            _ => path,
        }
    }

    /// Start a transaction, waiting for the write lock. Writing in one
    /// that's read first wouldn't wait: `SQLite` can't let a reader's view
    /// go, so a writer at that moment, however brief, would fail it at once.
    fn begin(&self) -> Result<()> {
        let since = std::time::Instant::now();
        self.conn().execute_batch("BEGIN IMMEDIATE")?;
        crate::doing::waited_for_database(since);
        Ok(())
    }

    /// Run `f` atomically, for what usually only reads, so a writer doesn't
    /// hold it up. Should it need to write beside a writer, which it can't
    /// wait for having read, it's undone and run again, waiting: so `f`
    /// must change nothing but the database.
    pub fn reading_first<T>(&self, f: impl Fn() -> Result<T>) -> Result<T> {
        let conn = self.conn();
        if !conn.is_autocommit() {
            return self.atomically(&f);
        }
        conn.execute_batch("BEGIN")?;
        match f().and_then(|value| Ok(conn.execute_batch("COMMIT").map(|()| value)?)) {
            Ok(value) => Ok(value),
            Err(e) => {
                if !conn.is_autocommit() {
                    conn.execute_batch("ROLLBACK")?;
                }
                if e.is_busy() { self.atomically(&f) } else { Err(e) }
            },
        }
    }

    /// Run `f` atomically, for what will write, having waited for the
    /// write lock. Savepoints nest, so this works inside an enclosing
    /// transaction too.
    pub fn atomically<T, E: From<Error>>(&self, f: impl FnOnce() -> std::result::Result<T, E>) -> std::result::Result<T, E> {
        let conn = self.conn();
        if conn.is_autocommit() {
            self.begin()?;
            return match f() {
                Ok(value) => {
                    conn.execute_batch("COMMIT").map_err(Error::from)?;
                    Ok(value)
                },
                Err(e) => {
                    conn.execute_batch("ROLLBACK").map_err(Error::from)?;
                    Err(e)
                },
            };
        }
        conn.execute_batch("SAVEPOINT atomically").map_err(Error::from)?;
        match f() {
            Ok(value) => {
                conn.execute_batch("RELEASE atomically").map_err(Error::from)?;
                Ok(value)
            },
            Err(e) => {
                conn.execute_batch("ROLLBACK TO atomically; RELEASE atomically").map_err(Error::from)?;
                Err(e)
            },
        }
    }

    /// Run `f` as `atomically` does, with what it did on the disk for good
    /// once this returns, for what can't be undone to be done after. Other
    /// commits may be forgotten if the power goes, though never in part.
    /// In a transaction already, it's as sure as that is.
    pub fn durably<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let conn = self.conn();
        if !conn.is_autocommit() {
            return self.atomically(f);
        }
        conn.execute_batch("PRAGMA synchronous = FULL")?;
        let done = self.atomically(f);
        conn.execute_batch("PRAGMA synchronous = NORMAL")?;
        done
    }

    /// A multihash's id, if the database knows of it.
    pub fn lookup(&self, key: Key<'_>) -> Result<Option<Id>> {
        Ok(self.conn()
            .prepare_cached("SELECT id FROM multihashes WHERE multihash = ?1")?
            .query_row([key.to_bytes()], |row| row.get(0))
            .optional()?)
    }

    /// A multihash's id, adding it if it's new.
    pub fn intern(&self, key: Key<'_>) -> Result<Id> {
        if key.len() > MAX_DIGEST_LEN {
            return Err(Error::Oversized(key.len()));
        }
        if let Some(id) = self.lookup(key)? {
            return Ok(id);
        }
        self.conn()
            .prepare_cached("INSERT INTO multihashes (multihash) VALUES (?1)")?
            .execute([key.to_bytes()])?;
        Ok(self.conn().last_insert_rowid())
    }
}

/// Read a multihash back out of a store.
fn decode_key(store: &'static str, bytes: &[u8]) -> Result<Multihash> {
    Multihash::decode(bytes).map_err(|e| Error::Invalid { store, reason: format!("multihash: {e}") })
}

/// Collect a query's rows of multihashes.
fn query_keys(db: &Db, store: &'static str, sql: &str) -> Result<Vec<Multihash>> {
    let mut stmt = db.conn().prepare(sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
    rows.map(|bytes| decode_key(store, &bytes?)).collect()
}

/// Split a binary CID into its prefix (see `cid_prefix`) and multihash,
/// if it's a valid CID.
fn split_cid(cid: &[u8]) -> Option<(&[u8], Key<'_>)> {
    let (prefix, mut rest) = match cid.split_first() {
        Some((0x01, mut rest)) => {
            crate::varint::read_minimal(&mut rest).ok()?;
            cid.split_at_checked(cid.len().checked_sub(rest.len())?)?
        },
        _ => (&[][..], cid),
    };
    let code = crate::varint::read_minimal(&mut rest).ok()?;
    let len = usize::try_from(crate::varint::read_minimal(&mut rest).ok()?).ok()?;
    if rest.len() != len {
        return None;
    }
    // CIDv0 is only ever sha2-256
    if prefix.is_empty() && (code != 0x12 || len != 32) {
        return None;
    }
    Some((prefix, Multihash::wrap(code, rest)))
}

/// The CID's version and codec, without the multihash: empty for CIDv0.
fn cid_prefix(cid: &Cidv1, version: CidVersion) -> Vec<u8> {
    match version {
        CidVersion::V0 => Vec::new(),
        CidVersion::V1 => {
            let mut prefix = vec![1];
            crate::varint::write(&mut prefix, cid.codec());
            prefix
        },
    }
}

//-----------//
//-[ Router ]-//
//-----------//

/// Indexes a repo's volumes: places each block in the most specialized
/// store of any volume which admits it, and remembers where everything
/// went, so a block is found without asking every volume.
///
/// The catalog's database is a volume too, which holds the structure:
/// UnixFS nodes, claims and IPLD, small and what's queried. Other volumes
/// mostly hold bulk, raw leaves and whole files. A block may be in more
/// than one volume, and the catalog knows of volumes which aren't
/// attached: it knows a block is in the repo, and what links to it, while
/// its bytes are somewhere else.
///
/// Placement is derived data: if it's lost or out of date, `reindex`
/// rebuilds it from the attached volumes.
pub struct Catalog {
    db: Db,
    /// Attached volumes, the catalog's own first.
    volumes: Vec<Volume>,
    /// Each attached volume's id in `volumes`.
    ids: Vec<Id>,
    /// The order blocks are offered to stores in, as (volume, store)
    /// indices; the last should admit anything.
    placement: Vec<(usize, usize)>,
    /// The offset store, for sinks to settle the ranges of files they
    /// import.
    offsets: Option<Rc<OffsetStore>>,
    /// Where large blocks and whole files are kept, if anywhere.
    shards: Option<Rc<ShardStore>>,
    /// The claim store, for its index of tags.
    claims: Option<Rc<ClaimStore>>,
    /// This device's key, which signs the claims made here, if it has one.
    signer: Option<crate::keys::Key>,
    /// The account, by the host's uid, the catalog acts for: whose key
    /// signs, and whose user's claims it sees.
    uid: u32,
    /// How many bytes the account this acts for may have here, if it's
    /// limited: a friend's, in a protected mesh.
    quota: Option<u64>,
    /// Claims made in a batch, which its end signs at once.
    unsigned: std::cell::RefCell<Vec<Link>>,
    /// How deep in batches this is.
    batching: usize,
    /// In a batch that breathes: how long between breaths, and when it last
    /// took one.
    breathing: std::cell::Cell<Option<(std::time::Duration, std::time::Instant)>>,
    /// When each lost block was last asked for here, so it's only now and
    /// then.
    lost_asked: std::cell::RefCell<std::collections::HashMap<Vec<u8>, std::time::Instant>>,
    /// Anchors' states, by the sets they're of, and how they're shown.
    states: std::cell::RefCell<std::collections::HashMap<Vec<u8>, merge::State>>,
    views: std::cell::RefCell<std::collections::HashMap<Vec<u8>, merge::View>>,
    /// Each anchor's value and overlay marks as last looked up, with the
    /// database's version then: see `anchor_state`.
    anchor_states: std::cell::RefCell<std::collections::HashMap<Vec<u8>, overlay::AnchorState>>,
    /// Asks a running node for blocks that aren't here, if this fetches
    /// through one.
    fetcher: Option<Fetcher>,
    /// The key of the machine this is on, the node's, if it's said: the
    /// machine pins name, beside the account's own key.
    machine: Option<Link>,
    /// Blocks found missing in a transaction, which can't wait on the node
    /// writing them, to fetch once it's over.
    missed: std::cell::RefCell<Vec<Link>>,
    /// Git commits new here, to keep what their parents have as deltas on
    /// what they have; see `git_deltas`.
    commits: std::cell::RefCell<git::Commits>,
    /// While serving a user of the mesh this doesn't host, as a guest: who,
    /// and the claims shared with them, by multihash (see `as_guest`).
    guest: Option<(Link, std::collections::HashSet<Vec<u8>>)>,
    /// Leaves read here for this node's own ends, not yet written.
    uses: std::cell::RefCell<uses::Uses>,
    /// The volumes that take copies, by filesystem (see `room`).
    filesystems: Vec<room::Filesystem>,
    /// When what's stored on each was last measured.
    measured: std::cell::Cell<Option<std::time::Instant>>,
    /// Makes the copies onto another disk here that audits settle for, on
    /// the node's thread for them, if this is the node's: see
    /// `copying_here`.
    copying_here: Option<copying_here::Copier>,
}

/// Asks a running node to fetch blocks, just them, saying whether it
/// could ask.
pub type Fetcher = std::sync::Arc<dyn Fn(&[Link]) -> bool + Send + Sync>;

/// A set of an anchor in its history: the set, what it says the anchor
/// is, as of when, and the sets it replaces, if it says.
pub type SetOf = (Link, Link, u64, Option<Vec<Link>>);

/// Where a block is: an attached volume, by index, and the form it's in.
type Placement = (usize, String);

/// A volume the catalog knows of.
#[derive(Debug)]
pub struct VolumeInfo {
    pub name: String,
    pub kind: String,
    /// Where it was last seen.
    pub path: Option<PathBuf>,
    pub label: Vec<u8>,
    pub attached: bool,
    /// How many blocks are on it, by the index.
    pub blocks: u64,
}

/// A file or directory imported in place, mounted on an anchor which is
/// set to whatever it was last imported as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub anchor: Link,
    pub path: PathBuf,
    pub chunk_size: usize,
    pub width: usize,
    pub hidden: bool,
    /// Whether the path holds only what's changed of the anchor, written
    /// through `hk mount`, over what it was: a work directory, imported
    /// with the anchor's overlay marks rather than as all there is.
    pub overlay: bool,
}

impl Mount {
    /// How to import it again: a work directory's files with their mode
    /// and mtime, which the mount shows once they're committed.
    pub fn importer(&self) -> crate::import::Importer {
        crate::import::Importer {
            chunk_size: self.chunk_size,
            layout: crate::dag::BalancedLayout { width: self.width },
            hidden: self.hidden,
            preserve: self.overlay,
            ..crate::import::Importer::default()
        }
    }
}

/// What a rotation of the user's root seals its keys with, and how much of
/// the old root's say it signs again: see `Catalog::rotate_root`.
#[derive(Clone, Copy)]
pub struct Rotation<'a> {
    /// The passphrase the new root's sealed with
    pub passphrase: &'a [u8],
    /// The recovery code the key to succeed it is sealed with
    pub code: &'a [u8],
    pub cost: crate::keys::Cost,
    /// The old root's last signs to trust, one for each fork of its chain
    pub cutoffs: &'a [Link],
}

/// A claim a device signed, as `Catalog::signed_in` tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedClaim {
    pub cid: Link,
    /// What it says, unless it isn't here.
    pub claim: Option<Claim>,
    /// Whether the device is all that makes it count.
    pub alone: bool,
    pub retracted: bool,
}

/// What `drop_all` let go of.
#[derive(Debug, Default)]
pub struct Dropping {
    /// The leaves whose copies here were let go of.
    pub dropped: Vec<Multihash>,
    /// The bytes freed, less any moved out of kept files.
    pub freed: u64,
}

/// What `copy_to` did.
#[derive(Debug, Default)]
pub struct CopyReport {
    /// Copies made.
    pub copied: usize,
    /// Blocks which couldn't be read to be copied.
    pub unreadable: Vec<Multihash>,
    /// Dissolved claims copied, which aren't blocks.
    pub claims: usize,
}

/// What `Catalog::walk_under` calls with each block: its CID, its size if
/// known, and whether it's here.
pub type Visit<'a> = dyn FnMut(&Link, Option<u64>, bool) -> Result<()> + 'a;

/// A copy of a block, as other nodes are told of it: the volume it's on,
/// by label, and what that volume risks, itself included.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Replica {
    #[serde(with = "serde_bytes")]
    pub label: Vec<u8>,
    pub risks: Vec<String>,
}

/// Where a node would keep a block it's sent: its own volume's risks, and
/// the room there, if it's known; and how full it is, which says what
/// space costs it (see `balance`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Offer {
    pub risks: Vec<String>,
    pub free: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<crate::balance::Fill>,
}

/// The risk every volume runs of itself, by its label, so it means the
/// same volume to every catalog which knows it.
fn volume_risk(label: &[u8]) -> String {
    use std::fmt::Write as _;
    label.iter().fold("volume:".to_owned(), |mut risk, byte| {
        let _ = write!(risk, "{byte:02x}");
        risk
    })
}

/// Free space under a path.
fn free_space(path: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(path).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// A multihash of one's own.
pub(crate) fn owned(key: Key<'_>) -> Result<Multihash> {
    Multihash::try_wrap(key.code(), key.digest_ref()).map_err(|_| Error::Oversized(key.len()))
}

fn path_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

/// Where signs fork, given each one's CID and the sign before it: each
/// sign followed by more than one, or `None` for more than one first.
fn forks(signs: &[claims::Signed]) -> Vec<Option<Link>> {
    let mut followers: std::collections::BTreeMap<Option<Vec<u8>>, (Option<Link>, usize)> = std::collections::BTreeMap::new();
    for claims::Signed { prev, .. } in signs {
        let entry = followers.entry(prev.as_ref().map(Link::to_bytes)).or_insert_with(|| (prev.clone(), 0));
        entry.1 = entry.1.saturating_add(1);
    }
    followers.into_values().filter(|(_, n)| *n > 1).map(|(prev, _)| prev).collect()
}

/// How long a block an account put here stays in its repo with nothing
/// of its keeping it: collecting's grace period.
pub const HOLDING: std::time::Duration = std::time::Duration::from_hours(24 * 7);

/// The time from which a block put here is still in its putter's repo.
/// The recursive steps of a walk up a CTE `up (id)` by links: what links
/// to each block reached, among those `on` allows, a condition on
/// `up.id`. It's the `links` view a table at a time, since joining the
/// view itself builds all of it, every link deduplicated, at each step:
/// tens of milliseconds a walk, where this takes a fraction of one.
fn up_by_links(on: &str) -> String {
    format!(
        "UNION SELECT l.node FROM unixfs_links l JOIN up ON l.target = up.id WHERE {on}
         UNION SELECT l.block FROM ipld_links l JOIN up ON l.target = up.id WHERE {on}
         UNION SELECT c.claim FROM claim_targets t JOIN up ON t.target = up.id JOIN claims c ON c.id = t.claim
             WHERE c.claim IS NOT NULL AND {on}
         UNION SELECT c.claim FROM group_claims g JOIN up ON g.into_ = up.id JOIN claims c ON c.id = g.id
             WHERE c.claim IS NOT NULL AND {on}
         UNION SELECT r.source FROM refs r JOIN up ON r.target = up.id WHERE {on}"
    )
}

/// The step up a walk through what anchors were takes: to each anchor a
/// value reached was, in `anchors` (`anchor_history` or
/// `anchor_history_any`), by each half of it, as the database works out all of a
/// union joined to the walk before looking in it.
fn up_by_history(anchors: &str, on: &str) -> String {
    format!(
        "UNION SELECT a.anchor FROM {anchors}_sets a JOIN up ON a.value = up.id WHERE {on}
         UNION SELECT a.anchor FROM {anchors}_views a JOIN up ON a.value = up.id WHERE {on}"
    )
}

fn held_since() -> i64 {
    i64::try_from(now().saturating_sub(HOLDING.as_secs())).unwrap_or(i64::MAX)
}

/// Seconds since the epoch.
fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Milliseconds since the epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

fn path_from(bytes: &[u8]) -> PathBuf {
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// The migration saying kept files are the same as their roots.
const KEPT_ROOTS: &str = "kept files are the same as their roots";

/// Public claims made before what's public was kept by unit, built so.
const PUBLIC_UNITS: &str = "what's public is kept by unit";

/// The migration walking what each keep and anchor holds, once.
const PATHS_INSIDE: &str = "paths in the repo are recorded from it";
const KEPT_REACH: &str = "what's kept is kept by holder";

/// The migration walking it all again, once, for repos where anchors
/// went unwalked as a user was named by a first event (0.5.7).
const SHARD_MODES: &str = "every blob in the shards is its owner's to read alone";
const KEPT_REACH_AGAIN: &str = "what's kept is walked again, for anchors missed";

/// What `Catalog::pinned_devices` asks, of a block's multihash (`?1`):
/// the devices the keeps of what holds it are pinned on. Sorted with `+`,
/// so the sort's not done by reading every multihash in order, in search
/// of the few pinned on.
fn pinned_sql() -> String {
    format!(
        "WITH RECURSIVE up (h) AS (
             SELECT r.holder FROM multihashes m JOIN kept_reach r ON r.block = m.id WHERE m.multihash = ?1
             UNION SELECT e.holder FROM kept_edges e JOIN up ON e.child = up.h
         )
         SELECT DISTINCT o.prefix, d.multihash FROM up JOIN claim_targets t ON t.target = up.h JOIN claims c ON c.id = t.claim JOIN keep_on o ON o.claim = c.id
             JOIN multihashes d ON d.id = o.device
         WHERE c.kind = 'keep' AND {} ORDER BY +d.multihash",
        claims::LIVE
    )
}

/// Uses noted are written as the catalog's let go of, waiting for what's
/// writing as any write does: there's no later to keep them for.
impl Drop for Catalog {
    fn drop(&mut self) {
        let _ = self.uses.borrow_mut().flush(&self.db, true);
    }
}

impl Catalog {
    /// Open a repo directory with the standard stores, attach whichever
    /// other volumes are where they were last seen, and catch up with
    /// them.
    pub fn open_repo(dir: &Path) -> Result<Self> {
        Self::opening(dir, true)
    }

    /// Open a repo as `open_repo` does, but without catching up with its
    /// volumes: for what opens it again and again beside a node, which
    /// catches up for everyone (see `catching_up`). On a remote volume,
    /// catching up is a look at every shard: on miny, 8,800 through rclone
    /// and 2.6 s, which the standing jobs' thread did every 2 s.
    pub fn open_repo_as_is(dir: &Path) -> Result<Self> {
        Self::opening(dir, false)
    }

    fn opening(dir: &Path, catching_up: bool) -> Result<Self> {
        crate::private::make_dir(dir)?;
        let path = dir.join("blocks.db");
        let db = Db::open(&path)?;
        let shards = ShardStore::open(db.clone(), &dir.join("shards"))?;
        let mut catalog = Self::with_shards(db, Some(shards))?;
        // A repo with no config is given one, saying its own volume's
        // capacity rather than leaving it to be guessed; one another
        // account owns is left to it
        let _ = crate::config::Config::write_default(dir);
        // Uses fade over the ttl the repo's configured with; a config that
        // won't read is said so by whatever reads it for itself
        let config = crate::config::Config::load(dir).unwrap_or_default();
        catalog.uses = std::cell::RefCell::new(uses::Uses::new(config.node.ttl.unwrap_or(crate::config::TTL)));
        catalog.locate(0, &path)?;
        catalog.migrate(PATHS_INSIDE, Self::record_paths_inside)?;
        catalog.attach_known()?;
        // Leaves go where the config says there's room, as the main mesh's
        // node weighs it; a node of another mesh, or told otherwise, loads
        // its own
        catalog.load_volumes(&Capacities::of(&config, &config.node, None));
        // Left to the node's thread, if one's running (`catching_up`)
        if catching_up && !catching_up::held(dir) {
            catalog.catch_up_if_free()?;
        }
        catalog.sign_as(dir)?;
        // Once there's a key to say it with, in one sign; another time if
        // something else is writing, as opening's not to wait on it
        if !catalog.migrated(KEPT_ROOTS)? {
            match catalog.batch(|catalog| catalog.migrate(KEPT_ROOTS, Self::say_kept_roots)) {
                Err(e) if e.is_busy() => {},
                done => done?,
            }
        }
        if !catalog.migrated(PUBLIC_UNITS)? {
            match catalog.batch(|catalog| catalog.migrate(PUBLIC_UNITS, |catalog| catalog.claims.as_ref().map_or(Ok(()), |claims| claims.rebuild_public()))) {
                Err(e) if e.is_busy() => {},
                done => done?,
            }
        }
        Ok(catalog)
    }

    /// Say a kept file is the same as the UnixFS root it was imported as,
    /// read as a file: its whole multihash, a raw sha2-256 CID, is the CID
    /// of it as DASL and `ATproto` name a blob, and one any layout of it can
    /// be checked against. Nothing to say for a file of one chunk, whose
    /// root is that. Known by having just hashed it, so not checked again.
    fn say_kept_root(&self, blob: Key<'_>, root: &Link) -> Result<()> {
        if root.multihash().to_bytes() == blob.to_bytes() {
            return Ok(());
        }
        let blob: Link = Cidv1::new(crate::cid::RAW_CODEC, owned(blob)?).into();
        let Some(same) = crate::claim::Same::new([root.clone(), blob], Some(crate::same::UNIXFS.to_owned())) else {
            return Ok(());
        };
        self.put_claim(&Claim::Same(same)).map(drop)
    }

    /// A kept file's root, by its multihash: a dag-pb node, as a file of
    /// more than one chunk's is, unless it's the file's own multihash.
    fn kept_root(blob: Key<'_>, root: Key<'_>) -> Result<Link> {
        let codec = if root.to_bytes() == blob.to_bytes() { crate::cid::RAW_CODEC } else { crate::cid::DAG_PB_CODEC };
        Ok(Cidv1::new(codec, owned(root)?).into())
    }

    /// Say each kept file, as `shard_roots` has them, is the same as its
    /// roots: what was kept before files said so.
    fn say_kept_roots(&self) -> Result<usize> {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare(
                "SELECT b.multihash, r.multihash FROM shard_roots s
                 JOIN multihashes b ON b.id = s.blob JOIN multihashes r ON r.id = s.root",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (blob, root) in &rows {
            let (blob, root) = (decode_key("kept roots", blob)?, decode_key("kept roots", root)?);
            self.say_kept_root(blob.as_ref(), &Self::kept_root(blob.as_ref(), root.as_ref())?)?;
        }
        Ok(rows.len())
    }

    /// Act for the user running this, signing with their device key here
    /// (see `keys::account_key`), made if there's none yet. Until the
    /// account makes or joins a mesh, its device key is its user; once it
    /// has one, what this node signed counts once the user certifies it.
    fn sign_as(&mut self, dir: &Path) -> Result<()> {
        let uid = rustix::process::getuid().as_raw();
        self.act_for(uid, crate::keys::account_key(dir, uid)?)
    }

    /// Act for one of the host's users, signing with its key here: what
    /// it says is signed with it, and what's seen is what counts for its
    /// user.
    pub fn act_for(&mut self, uid: u32, key: crate::keys::Key) -> Result<()> {
        self.uid = uid;
        if let Some(claims) = &self.claims {
            claims.set_device(uid, &key.id())?;
        }
        self.signer = Some(key);
        self.refresh_acting()
    }

    /// See and hold as another account for a while, as a node serving
    /// several does: what `f` reads is what counts for that account, and
    /// what it puts is held for it. Nothing's signed meanwhile, the key
    /// being this account's, nor is its quota the other's; then it acts
    /// for this account again.
    /// See as a user of the mesh this doesn't host would be let see, for a
    /// while, as a guest: the sets of views of anchors they may read, those
    /// made for their own views, the signatures and tombs of those, and
    /// what the sets reach; nothing else. What they're let see is shared
    /// with them wherever it is, so a machine hosting them may have it.
    /// Nothing's held or signed meanwhile.
    pub fn as_guest<R>(&mut self, user: &Link, f: impl FnOnce(&Self) -> R) -> Result<R> {
        let claims = self.claims.clone().ok_or(Error::NoClaims)?;
        let shared = claims.guest_claims(user)?.iter().map(Multihash::to_bytes).collect();
        let (signer, quota) = (self.signer.take(), self.quota.take());
        self.guest = Some((user.clone(), shared));
        claims.act_as(Some(user));
        // What anchors were is as whoever was acting saw them
        self.anchor_states.borrow_mut().clear();
        let seen = f(self);
        self.guest = None;
        self.signer = signer;
        self.quota = quota;
        self.refresh_acting()?;
        Ok(seen)
    }

    /// The claims shared with a user of the mesh, as `as_guest` sees them,
    /// by CID.
    pub fn guest_claims(&self, user: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut cids = Vec::new();
        for key in claims.guest_claims(user)? {
            cids.extend(self.cid_of(key.as_ref())?);
        }
        Ok(cids)
    }

    /// The users who share a view of an anchor with this one, either way:
    /// whose this may read or write, or who may read or write this one's.
    pub fn related(&self, user: &Link) -> Result<Vec<Link>> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.related(user)
    }

    pub fn viewing<R>(&mut self, uid: u32, f: impl FnOnce(&Self) -> R) -> Result<R> {
        if uid == self.uid {
            return Ok(f(self));
        }
        let (home, signer, quota) = (self.uid, self.signer.take(), self.quota.take());
        self.uid = uid;
        let seen = self.refresh_acting().map(|()| f(self));
        self.uid = home;
        self.signer = signer;
        self.quota = quota;
        self.refresh_acting()?;
        seen
    }

    /// Sign claims with this key from now on, as this account's.
    pub fn set_signer(&mut self, key: crate::keys::Key) -> Result<()> {
        self.act_for(self.uid, key)
    }

    /// The key claims made here are signed with, if any.
    pub const fn signer(&self) -> Option<&crate::keys::Key> {
        self.signer.as_ref()
    }

    /// Limit the bytes the account this acts for may have here.
    pub const fn set_quota(&mut self, quota: Option<u64>) {
        self.quota = quota;
    }

    /// The bytes of the blocks here that the account this acts for put
    /// here: its tally, against its quota.
    pub fn used(&self) -> Result<u64> {
        let used: i64 = self.db.conn()
            .prepare_cached(
                "SELECT coalesce(sum(size), 0) FROM holdings
                 WHERE uid = ?1 AND block IN (SELECT block FROM blocks)",
            )?
            .query_row([self.uid], |row| row.get(0))?;
        Ok(u64::try_from(used).unwrap_or_default())
    }

    /// The bytes of every block here, whoever put it: what a node's target
    /// is of.
    pub fn stored(&self) -> Result<u64> {
        let stored: i64 = self.db.conn()
            .prepare_cached(
                "SELECT coalesce(sum(size), 0) FROM
                 (SELECT max(size) AS size FROM holdings WHERE block IN (SELECT block FROM blocks) GROUP BY block)",
            )?
            .query_row([], |row| row.get(0))?;
        Ok(u64::try_from(stored).unwrap_or_default())
    }

    /// A block's bytes, as they were tallied when it was put here, if it
    /// was.
    pub fn held_size(&self, key: Key<'_>) -> Result<Option<u64>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(None);
        };
        let size: Option<i64> = self.db.conn().prepare_cached("SELECT max(size) FROM holdings WHERE block = ?1")?.query_row([id], |row| row.get(0))?;
        Ok(size.and_then(|size| u64::try_from(size).ok()))
    }

    /// Every block here the account this acts for put here, whenever it
    /// did, by CID.
    pub fn held(&self) -> Result<Vec<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT m.multihash FROM holdings h JOIN multihashes m ON m.id = h.block
                 WHERE h.uid = ?1 AND h.block IN (SELECT block FROM blocks) ORDER BY h.block",
            )?
            .query_map([self.uid], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut held = Vec::new();
        for bytes in rows {
            let key = decode_key("router", &bytes)?;
            if let Some(cid) = self.cid_of(key.as_ref())? {
                held.push(cid);
            }
        }
        Ok(held)
    }

    /// The quota, and how much of it's left, if there is one.
    pub fn quota_left(&self) -> Result<Option<(u64, u64)>> {
        self.quota.map(|quota| Ok((quota, quota.saturating_sub(self.used()?)))).transpose()
    }

    /// The uid of the account this acts for.
    pub const fn uid(&self) -> u32 {
        self.uid
    }

    /// The account this acts for, if it's said anything yet.
    pub fn account(&self) -> Result<Option<claims::Account>> {
        self.claims.as_ref().map_or(Ok(None), |claims| claims.account(self.uid))
    }

    /// Whether a block is a claim another of the host's accounts made
    /// here, which isn't for this account's mesh to hear of.
    pub fn withheld(&self, cid: &Link) -> Result<bool> {
        self.claims.as_ref().map_or(Ok(false), |claims| claims.withheld(cid.multihash(), self.uid))
    }

    /// The root key of the user this acts for, if its account is in a mesh.
    pub fn user(&self) -> Result<Option<Link>> {
        Ok(self.account()?.and_then(|account| account.user))
    }

    /// Make `root` the user of the account this acts for, in place of any
    /// other: joining a user's mesh.
    pub fn set_user(&self, root: &Link) -> Result<()> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.set_user(self.uid, root)?;
        self.refresh_acting()
    }

    /// Make `root` the user of the account this acts for, joining its
    /// mesh, with what the repo named before beside what the user names: a
    /// head of the user's root anchor of its own, merged with the rest.
    pub fn join_user(&self, root: &Link) -> Result<()> {
        let before = self.root_anchor()?;
        let named = before.as_ref().map(|anchor| self.anchor_value(anchor)).transpose()?.flatten();
        self.set_user(root)?;
        if let (Some(value), Some(anchor)) = (named, self.root_anchor()?)
            && Some(&anchor) != before.as_ref()
        {
            self.set_anchor_beside(&anchor, &value)?;
        }
        Ok(())
    }

    /// The root anchor of who this acts for, the top of what they've
    /// named: their user's, or until there's one, their device's.
    ///
    /// A user named by a first event has the root anchor of its first root
    /// key, which no rotation changes, and which the key had before it.
    pub fn root_anchor(&self) -> Result<Option<Link>> {
        let key = match self.account()?.and_then(|account| account.acts_for().cloned()) {
            Some(key) => match self.claims.as_ref().map(|claims| claims.first_event(&key)).transpose()?.flatten() {
                Some(first) => first.root().cloned().unwrap_or(key),
                None => key,
            },
            None => match &self.signer {
                Some(signer) => signer.id(),
                None => return Ok(None),
            },
        };
        Ok(Some(crate::claim::root_anchor(&key)?))
    }

    /// See what counts for the account's user.
    fn refresh_acting(&self) -> Result<()> {
        // What anchors were is as whoever was acting saw them
        self.anchor_states.borrow_mut().clear();
        if let Some(claims) = &self.claims {
            let account = claims.account(self.uid)?;
            claims.act_as(account.as_ref().and_then(claims::Account::acts_for));
        }
        Ok(())
    }

    /// Put a claim, signed with this device's key if it has one: at once,
    /// or in a batch, with the rest of the batch's claims when it ends.
    /// Returns the claim's CID.
    pub fn put_claim(&self, claim: &Claim) -> Result<Link> {
        self.put_block(&claim.block(), CidVersion::V1)?;
        let cid = claim.cid();
        if let Some(key) = self.own_signer()? {
            if self.batching > 0 {
                self.unsigned.borrow_mut().push(cid.clone());
            } else {
                self.sign_with(key, [cid.clone()])?;
            }
        }
        Ok(cid)
    }

    /// The key this signs with as its account, if it's the account's still:
    /// refused if another process has given the account a key of its own
    /// since this was opened (`hk device split`), as what the old one signs
    /// counts for no one now.
    fn own_signer(&self) -> Result<Option<&crate::keys::Key>> {
        let (Some(key), Some(claims)) = (&self.signer, &self.claims) else {
            return Ok(self.signer.as_ref());
        };
        match claims.account(self.uid)?.and_then(|account| account.device) {
            Some(device) if device != key.id() => Err(Error::User(format!(
                "this account signs with another key now, {}, given it since this was opened (hk device split): start this again, as the mount and the node",
                crate::keys::peer_id(&device)
            ))),
            _ => Ok(Some(key)),
        }
    }

    /// Sign claims with a key, those it hasn't already, in one sign which
    /// follows the key's last. Returns the sign's CID, if there was
    /// anything to sign.
    ///
    /// The key's last sign is read and the next written in one
    /// transaction, so two writers can't both follow it: the second
    /// fails, rather than forking the chain.
    /// Sign claims here with a key other than this device's, as a sealed
    /// anchor's owner key signs its heads: in one sign following the
    /// key's last here. Returns the sign's CID, if there was anything to
    /// sign.
    pub fn sign_with_key(&self, key: &crate::keys::Key, claims: impl IntoIterator<Item = Link>) -> Result<Option<Link>> {
        self.sign_with(key, claims)
    }

    fn sign_with(&self, key: &crate::keys::Key, claims: impl IntoIterator<Item = Link>) -> Result<Option<Link>> {
        let store = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut fresh = Vec::new();
        for claim in claims {
            if !store.signed_by(&claim, &key.id())? {
                fresh.push(claim);
            }
        }
        if fresh.is_empty() {
            return Ok(None);
        }
        self.db.atomically(|| {
            // Take the write lock before reading the head
            self.db.conn().prepare_cached("DELETE FROM sign_claims WHERE 0")?.execute([])?;
            let prev = store.head(&key.id())?;
            let Some(sign) = crate::claim::Sign::new(key, fresh, prev, now()) else {
                return Ok(None);
            };
            let sign = Claim::Sign(sign);
            self.put_block(&sign.block(), CidVersion::V1)?;
            Ok(Some(sign.cid()))
        })
    }

    /// Sign what a batch has said so far.
    fn sign_batch(&self) -> Result<()> {
        let unsigned = std::mem::take(&mut *self.unsigned.borrow_mut());
        if let Some(key) = self.own_signer()? {
            self.sign_with(key, unsigned)?;
        }
        Ok(())
    }

    /// Where to cut a device's chain of signs, revoking it, to trust what
    /// it signed as of a time: its last sign then, following the chain
    /// from its first. Nothing, if its first came after. Only for a chain
    /// that doesn't fork: once a copy of the key has signed, when isn't
    /// to be trusted, and only a sign is.
    pub fn cutoff_at(&self, device: &Link, until: u64) -> Result<Option<Link>> {
        let signs = self.claims.as_ref().ok_or(Error::NoClaims)?.signs_by(device)?;
        if let Some(fork) = forks(&signs).first() {
            let at = fork.as_ref().map_or_else(|| "its start".to_owned(), ToString::to_string);
            return Err(Error::User(format!("{} has more than one chain of signs, forking at {at}: its key was copied, so revoke it up to a sign rather than a time", crate::keys::peer_id(device))));
        }
        let mut cutoff = None;
        let after: std::collections::HashMap<Option<Vec<u8>>, &claims::Signed> = signs.iter().map(|signed| (signed.prev.as_ref().map(Link::to_bytes), signed)).collect();
        let mut next = after.get(&None);
        while let Some(signed) = next.filter(|signed| signed.at <= until) {
            cutoff = Some(signed.sign.clone());
            next = after.get(&Some(signed.sign.to_bytes()));
        }
        Ok(cutoff)
    }

    /// Where a device's signs fork: each sign followed by more than one,
    /// or `None` for more than one first sign.
    pub fn forks(&self, device: &Link) -> Result<Vec<Option<Link>>> {
        Ok(forks(&self.claims.as_ref().ok_or(Error::NoClaims)?.signs_by(device)?))
    }

    /// Make a user for this repo, as a mesh is made: a new root key, which
    /// certifies this device, sealed with a passphrase, and the user's
    /// first event, naming them, committed to a next key sealed with a new
    /// recovery code (see `name_user`). Returns the root, which is nowhere
    /// else unsealed, and the code, which is nowhere else at all.
    ///
    /// What the repo's root anchor was, the new user's is: what it named
    /// before it was in a mesh, it still names. (A repo joining a mesh
    /// can't do the same, the user's root being whatever the mesh says.)
    pub fn found_user(&self, passphrase: &[u8], cost: crate::keys::Cost) -> Result<(crate::keys::Key, zeroize::Zeroizing<String>)> {
        let device = self.signer.as_ref().ok_or_else(|| Error::User("this repo has no key to sign with".into()))?.id();
        if self.user()?.is_some() {
            return Err(Error::User("this repo has a user already".into()));
        }
        let named = self.root_anchor()?.map(|anchor| self.anchor_value(&anchor)).transpose()?.flatten();
        let root = crate::keys::Key::generate()?;
        let code = crate::keys::recovery_code()?;
        let user = self.first_event(&root, crate::keys::recovery_secret(&code).as_bytes(), cost)?;
        self.set_user(&user)?;
        self.certify(&root, &device)?;
        if let (Some(value), Some(anchor)) = (named, self.root_anchor()?) {
            self.set_anchor(&anchor, &value)?;
        }
        self.keep_root()?;
        self.seal(&root, passphrase, cost)?;
        Ok((root, code))
    }

    /// A user's first event, from their root key: a next key, sealed with
    /// the recovery code in a block kept as the sealed root is, and a user
    /// claim naming the root and the next by its hidden name, which the
    /// root signs (see `claim::User`). Returns the user it names.
    fn first_event(&self, root: &crate::keys::Key, code: &[u8], cost: crate::keys::Cost) -> Result<Link> {
        let next = crate::keys::Key::generate()?;
        let hidden = crate::keys::hidden(&next.id()).ok_or(Error::NoClaims)?;
        let block = crate::keys::Sealed::seal_hidden(&next, crate::keys::NEXT, code, cost)?.block();
        self.put_block(&block, CidVersion::V1)?;
        self.keep(&crate::cid::AnyCid::V1(block.cid().clone()))?;
        let first = crate::claim::User::new(root.id(), hidden).ok_or(Error::NoClaims)?;
        let claim = Claim::User(first.clone());
        self.put_block(&claim.block(), CidVersion::V1)?;
        self.sign_with(root, [claim.cid()])?;
        Ok(first.name())
    }

    /// Name the user by a first event in place of their root key, once:
    /// the root speaks for them as before, through the event, so nothing
    /// it or their devices signed is signed again; each account of theirs
    /// here takes the new name, and their other machines do once they hear
    /// (see `take_up_names`). Their root anchor stays, as it's the root
    /// key's. Returns the new name.
    pub fn name_user(&self, root: &crate::keys::Key, code: &[u8], cost: crate::keys::Cost) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let user = self.user()?.ok_or_else(|| Error::User("this repo has no user".into()))?;
        if user != root.id() {
            return Err(Error::User(if claims.first_event(&user)?.is_some() {
                "the user's named by a first event already, committed to the key to succeed the root: only a rotation commits again".into()
            } else {
                "that's not the user's root key".into()
            }));
        }
        if !claims.firsts(&root.id())?.is_empty() {
            return Err(Error::User("the root key has a first event already, which the user takes up".into()));
        }
        let named = self.first_event(root, code, cost)?;
        self.take_up_names()?;
        Ok(named)
    }

    /// Rotate the user's root key to the key their latest root event
    /// committed to, `next`, opened with the recovery code. In one sign by
    /// the new root, a rotation claim, committing to a new key sealed under
    /// a new code, and every claim but signs the old root signed in its
    /// chains up to `cutoffs`, so what it said counts still and what it
    /// signs later doesn't (see `root_chain`). The new root's sealed with
    /// the passphrase; the old root's seals and the spent next key's are
    /// kept no more. Returns the new root's ID.
    pub fn rotate_root(&self, old: &crate::keys::Key, next: &crate::keys::Key, keys: Rotation<'_>) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let user = self.user()?.ok_or_else(|| Error::User("this repo has no user".into()))?;
        if claims.signing_root(&user)?.as_ref() != Some(&old.id()) {
            return Err(Error::User("the user isn't named by a first event with that key as their root: `hk device recovery` names them so".into()));
        }
        let (event, committed) = claims.latest_event(&user)?.ok_or(Error::NoClaims)?;
        if crate::keys::hidden(&next.id()).as_ref() != Some(&committed) {
            return Err(Error::User("that's not the key the root committed to".into()));
        }
        let spent = self.next_seals()?;
        let old_seals = self.seals()?;
        let then = crate::keys::Key::generate()?;
        let hidden = crate::keys::hidden(&then.id()).ok_or(Error::NoClaims)?;
        let block = crate::keys::Sealed::seal_hidden(&then, crate::keys::NEXT, keys.code, keys.cost)?.block();
        self.put_block(&block, CidVersion::V1)?;
        self.keep(&crate::cid::AnyCid::V1(block.cid().clone()))?;
        let rotate = Claim::Rotate(crate::claim::Rotate::new(event, next.id(), hidden).ok_or(Error::NoClaims)?);
        self.put_block(&rotate.block(), CidVersion::V1)?;
        let again = claims.signed_in_chains(&old.id(), keys.cutoffs)?;
        self.sign_with(next, std::iter::once(rotate.cid()).chain(again))?;
        let new = self.seal(next, keys.passphrase, keys.cost)?;
        // Every keep of each, counting or not, so none counts again
        for (cid, _) in old_seals.iter().chain(&spent).filter(|(cid, _)| *cid != new) {
            for keep in claims.keeps_of(cid.multihash())? {
                self.put_claim(&Claim::Tomb(Tomb::new([keep]).ok_or(Error::NoClaims)?))?;
            }
        }
        Ok(next.id())
    }

    /// Have each account here whose user is a root key take up the name of
    /// the user its first event names, if exactly one does: as on the
    /// user's other machines, once they've heard of it. Two first events
    /// of one key are a copy of it at work, and neither is taken up. Says
    /// whether any account was renamed.
    pub fn take_up_names(&self) -> Result<bool> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut renamed = false;
        for account in claims.accounts()? {
            let Some(user) = account.user.filter(crate::keys::is_key) else {
                continue;
            };
            if let [first] = claims.firsts(&user)?.as_slice() {
                claims.set_user(account.uid, &first.name())?;
                renamed = true;
            }
        }
        if renamed {
            self.refresh_acting()?;
        }
        Ok(renamed)
    }

    /// Seal the user's root key with a passphrase, as a block this repo
    /// keeps, and so wherever the mesh keeps what it keeps. Returns its
    /// CID.
    pub fn seal(&self, root: &crate::keys::Key, passphrase: &[u8], cost: crate::keys::Cost) -> Result<Link> {
        let block = crate::keys::Sealed::seal(root, passphrase, cost)?.block();
        self.put_block(&block, CidVersion::V1)?;
        let cid = crate::cid::AnyCid::V1(block.cid().clone());
        self.keep(&cid)?;
        Ok(cid)
    }

    /// Seal the user's root key again with a new passphrase, retiring every
    /// seal of it before: each is kept no more, so the old passphrase opens
    /// nothing here, nor wherever the retraction goes. Returns the new
    /// seal's CID.
    ///
    /// Copies of an old seal taken already, as on a stolen device or a
    /// volume's superblock, still open with the old passphrase.
    pub fn change_passphrase(&self, root: &crate::keys::Key, passphrase: &[u8], cost: crate::keys::Cost) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let old = self.seals()?;
        let new = self.seal(root, passphrase, cost)?;
        // Every keep of each, counting or not, so none counts again
        for (cid, _) in old.iter().filter(|(cid, _)| *cid != new) {
            for keep in claims.keeps_of(cid.multihash())? {
                self.put_claim(&Claim::Tomb(Tomb::new([keep]).ok_or(Error::NoClaims)?))?;
            }
        }
        Ok(new)
    }

    /// The user's root key, the one that signs now, sealed, wherever it's
    /// here, by CID: but for seals retired by a change of passphrase (see
    /// `change_passphrase`).
    pub fn seals(&self) -> Result<Vec<(Link, crate::keys::Sealed)>> {
        let Some(user) = self.user()? else {
            return Ok(Vec::new());
        };
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut found = Vec::new();
        // The root that signs now: a root rotated away from opens nothing
        let root = claims.signing_root(&user)?.unwrap_or(user);
        for source in self.backrefs(root.multihash())? {
            if let Some(cid) = self.cid_of(source.as_ref())?
                && let Some(block) = self.get_block(&cid)?
                && let Some(sealed) = crate::keys::Sealed::parse(block.data())
                && *sealed.key() == root
                && sealed.what().is_none()
                && !claims.retired(cid.multihash())?
            {
                found.push((cid, sealed));
            }
        }
        Ok(found)
    }

    /// The keys that name the user: the user itself, if it's a key, and
    /// every root key they've had, if they're named by a first event.
    pub fn root_keys(&self) -> Result<Vec<Link>> {
        let Some(user) = self.user()? else {
            return Ok(Vec::new());
        };
        self.claims.as_ref().ok_or(Error::NoClaims)?.roots_of(&user)
    }

    /// The user's first event, if they're named by one.
    pub fn first(&self) -> Result<Option<crate::claim::User>> {
        let Some(user) = self.user()? else {
            return Ok(None);
        };
        self.claims.as_ref().ok_or(Error::NoClaims)?.first_event(&user)
    }

    /// The root the user signs with now and the hidden name of the key it's
    /// committed to succeed it, if they're named by a first event: from
    /// their latest root event, the first or a rotation.
    pub fn latest_root(&self) -> Result<Option<(Link, Link)>> {
        let (Some(user), Some(claims)) = (self.user()?, self.claims.as_ref()) else {
            return Ok(None);
        };
        let (Some(root), Some((_, next))) = (claims.signing_root(&user)?, claims.latest_event(&user)?) else {
            return Ok(None);
        };
        Ok(Some((root, next)))
    }

    /// The key the user's latest root event committed to as the next root,
    /// sealed with the recovery code, wherever it's here, by CID.
    pub fn next_seals(&self) -> Result<Vec<(Link, crate::keys::Sealed)>> {
        let mut found = Vec::new();
        if let Some((_, key)) = self.latest_root()? {
            for source in self.backrefs(key.multihash())? {
                if let Some(cid) = self.cid_of(source.as_ref())?
                    && let Some(block) = self.get_block(&cid)?
                    && let Some(sealed) = crate::keys::Sealed::parse(block.data())
                    && *sealed.key() == key
                    && sealed.what() == Some(crate::keys::NEXT)
                {
                    found.push((cid, sealed));
                }
            }
        }
        Ok(found)
    }

    /// The key to succeed the user's root key, opened with the recovery
    /// code.
    pub fn next_key(&self, code: &[u8]) -> Result<crate::keys::Key> {
        let seals = self.next_seals()?;
        if seals.is_empty() {
            return Err(Error::User(if self.first()?.is_none() {
                "the user isn't named by a first event, so the root key hasn't committed to a key to succeed it: `hk device recovery` does".into()
            } else {
                "the key the root committed to isn't here, sealed".into()
            }));
        }
        seals.iter()
            .find_map(|(_, sealed)| sealed.open_with(code).filter(|(_, more)| more.is_empty()).map(|(key, _)| key))
            .ok_or_else(|| Error::User("that's not the recovery code".into()))
    }

    /// The user's keys sealed here, root and next, which are kept whatever
    /// else is, by CID.
    fn sealed_keys(&self) -> Result<Vec<Link>> {
        Ok(self.seals()?.into_iter().chain(self.next_seals()?).map(|(cid, _)| cid).collect())
    }

    /// Every user's root key sealed here, whoever's user this repo is: as
    /// when it's been brought in a CAR, for a repo with no devices left.
    pub fn sealed_roots(&self) -> Result<Vec<crate::keys::Sealed>> {
        let mut found = Vec::new();
        for key in self.keys()? {
            if let Some(cid) = self.cid_of(key.as_ref())?
                && cid.codec() == crate::cid::DAG_CBOR_CODEC
                && let Some(block) = self.get_block(&cid)?
                && let Some(sealed) = crate::keys::Sealed::parse(block.data())
                && sealed.what().is_none()
            {
                found.push(sealed);
            }
        }
        Ok(found)
    }

    /// Become a device of the user whose root key a passphrase opens, from
    /// what's here, as with no other device left to invite this one. Its
    /// other devices are as they were. Returns the user.
    pub fn restore_user(&self, passphrase: &[u8]) -> Result<Link> {
        let device = self.signer.as_ref().ok_or_else(|| Error::User("this repo has no key to sign with".into()))?.id();
        let seals = self.sealed_roots()?;
        if seals.is_empty() {
            return Err(Error::User("there's no sealed root key here: import one, from `hk dag export --sealed-root`".into()));
        }
        let opened: Vec<crate::keys::Key> = seals.iter().filter_map(|sealed| sealed.open(passphrase)).collect();
        if opened.is_empty() {
            return Err(Error::User("that's not the passphrase of any root key here".into()));
        }
        // A root rotated away from signs nothing: the one that signs now
        let mut signing = None;
        for root in opened {
            let user = self.speaks_for(&root)?;
            let rotated = match &self.claims {
                Some(claims) => claims.signing_root(&user)?.is_some_and(|signs| signs != root.id()),
                None => false,
            };
            if !rotated {
                signing = Some((root, user));
                break;
            }
        }
        let (root, user) = signing.ok_or_else(|| Error::User("that passphrase opens only root keys the user has rotated away from".into()))?;
        if self.user()?.is_some_and(|had| had != user) {
            return Err(Error::User("this repo has another user".into()));
        }
        self.certify(&root, &device)?;
        self.join_user(&user)?;
        self.keep_root()?;
        Ok(user)
    }

    /// The user a root key speaks for: the one its first event names, if
    /// one does, or else the key itself, as users were named before.
    pub fn speaks_for(&self, root: &crate::keys::Key) -> Result<Link> {
        let named = match &self.claims {
            Some(claims) => claims.user_of_root(&root.id())?,
            None => None,
        };
        Ok(named.unwrap_or_else(|| root.id()))
    }

    /// The user's root key, unsealed with its passphrase.
    pub fn root(&self, passphrase: &[u8]) -> Result<crate::keys::Key> {
        let seals = self.seals()?;
        if seals.is_empty() {
            return Err(Error::User("this repo has no sealed root key for its user".into()));
        }
        seals.iter()
            .find_map(|(_, sealed)| sealed.open(passphrase))
            .ok_or_else(|| Error::User("that's not the passphrase of the user's root key".into()))
    }

    /// Certify a device's key with the user's root key: a device claim the
    /// root signs. Returns the claim's CID.
    pub fn certify(&self, root: &crate::keys::Key, device: &Link) -> Result<Link> {
        let claim = Claim::Device(crate::claim::Device::new([device.clone()]).ok_or(Error::NoClaims)?);
        self.put_block(&claim.block(), CidVersion::V1)?;
        self.sign_with(root, [claim.cid()])?;
        Ok(claim.cid())
    }

    /// Found a mesh's grants with the user's root key: the first grant,
    /// giving the user `/`, which names the mesh. Returns its CID.
    pub fn found_grants(&self, root: &crate::keys::Key) -> Result<Link> {
        let founder = self.speaks_for(root)?;
        let grant = crate::claim::Grant::new([founder], None, ["/".to_owned()], [], [], []).ok_or(Error::NoClaims)?;
        let claim = Claim::Grant(grant);
        self.put_block(&claim.block(), CidVersion::V1)?;
        self.sign_with(root, [claim.cid()])?;
        Ok(claim.cid())
    }

    /// A mesh's grants, from its first, worked out: who holds what. None,
    /// if its first isn't here, or isn't a mesh's.
    pub fn grant_state(&self, genesis: &Link) -> Result<Option<crate::grants::State>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut signed = Vec::new();
        for (cid, grant, mut keys) in claims.grants()? {
            let mut by = Vec::new();
            let mut roots_of = Vec::new();
            for key in &keys {
                by.extend(claims.users_of(key)?);
                roots_of.extend(claims.user_of_root(key)?);
            }
            // A root key stands for the user whose first event speaks
            // through it, named or signing: as the user's own key did
            keys.extend(roots_of);
            let grant = grant.standing_for(|link| claims.user_of_root(link).ok().flatten());
            signed.push(crate::grants::Signed { cid, grant, by, keys });
        }
        Ok(crate::grants::State::new(genesis, signed))
    }

    /// Work out who may read and write users' views of anchors, as a mesh's
    /// grants say, for counting sets: as no one may but their owners, if
    /// its grants aren't here.
    pub fn refresh_access(&self, genesis: &Link) -> Result<()> {
        match self.grant_state(genesis)? {
            Some(state) => self.set_access(&state),
            None => self.claims.as_ref().ok_or(Error::NoClaims)?.set_access(&[], &[]),
        }
    }

    /// Put who the mesh's users are, and who may read and write their views
    /// of anchors, as grants worked out say, in place of what was.
    pub fn set_access(&self, state: &crate::grants::State) -> Result<()> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.set_access(&state.shares(), &state.users())
    }

    /// Give or take away commands on a view of an anchor, as the user this
    /// acts for, after every grant of the mesh here: on their own view, if
    /// `anchor` is an anchor, or on another's they may give these on, if
    /// it's a view of one (see `claim::view`). Taking write away, `stands`
    /// says which of the targets' sets still count. Refused if it wouldn't
    /// count. Returns its CID.
    pub fn grant_on(&self, genesis: &Link, anchor: &Link, target: &[Link], add: &[String], del: &[String], stands: &[Link]) -> Result<Link> {
        self.grant_on_until(genesis, anchor, target, add, del, stands, None)
    }

    /// Give or take away commands on a view of an anchor as `grant_on`
    /// does, what's given going at a time, if `until` says, in seconds
    /// since the epoch.
    #[allow(clippy::too_many_arguments)]
    pub fn grant_on_until(&self, genesis: &Link, anchor: &Link, target: &[Link], add: &[String], del: &[String], stands: &[Link], until: Option<u64>) -> Result<Link> {
        use crate::grants::{ANCHOR_GRANT, USER};
        let state = self.grant_state(genesis)?.ok_or_else(|| Error::User("this mesh's grants aren't here".into()))?;
        let user = self.user()?.ok_or_else(|| Error::User("this account has no user to grant as".into()))?;
        let (of, owner) = crate::claim::viewed(anchor).unwrap_or_else(|| (anchor.clone(), user.clone()));
        if !state.holds(&user, USER) {
            return Err(Error::User(format!("{} isn't a user of the mesh", crate::keys::peer_id(&user))));
        }
        for need in std::iter::once(ANCHOR_GRANT).chain(add.iter().chain(del).map(String::as_str)) {
            if !state.holds_on(&owner, &of, &user, need) {
                return Err(Error::User(format!("{} doesn't hold {need} on {}'s {of}", crate::keys::peer_id(&user), crate::keys::peer_id(&owner))));
            }
        }
        let grant = crate::claim::Grant::new(target.iter().cloned(), Some(of), add.iter().cloned(), del.iter().cloned(), stands.iter().cloned(), state.heads())
            .ok_or_else(|| Error::User("a grant names someone, and commands on an anchor given or taken away, not both".into()))?
            .until(until)
            .ok_or_else(|| Error::User("only what's given goes at a time: taking away lasts".into()))?;
        let cid = self.put_claim(&Claim::Grant(grant))?;
        self.refresh_access(genesis)?;
        Ok(cid)
    }

    /// The sets of a user's that count in a view of an anchor, that no other
    /// of theirs came after: what stands of theirs, taking their write away.
    pub fn latest_sets_by(&self, anchor: &Link, writer: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let sets = claims.sets(anchor.multihash())?;
        let theirs: Vec<&SetOf> = sets.iter().filter(|(set, ..)| claims.signed_by_user(set, writer).unwrap_or(false)).collect();
        let replaced: std::collections::HashSet<Vec<u8>> = theirs.iter().flat_map(|(.., prev)| prev.iter().flatten().map(Link::to_bytes)).collect();
        Ok(theirs.into_iter().filter(|(set, ..)| !replaced.contains(&set.to_bytes())).map(|(set, ..)| set.clone()).collect())
    }

    /// Give or take away mesh commands, as the user this acts for, after
    /// every grant of the mesh here: a grant signed with this device's
    /// key. Refused if it wouldn't count. Returns its CID.
    pub fn grant(&self, genesis: &Link, target: &[Link], add: &[String], del: &[String]) -> Result<Link> {
        let state = self.grant_state(genesis)?.ok_or_else(|| Error::User("this mesh's grants aren't here".into()))?;
        let user = self.user()?.ok_or_else(|| Error::User("this account has no user to grant as".into()))?;
        for need in [crate::grants::USER, crate::grants::GRANT].into_iter().chain(add.iter().chain(del).map(String::as_str)) {
            if !state.holds(&user, need) {
                return Err(Error::User(format!("{} doesn't hold {need}, so can't give or take it away", crate::keys::peer_id(&user))));
            }
        }
        let grant = crate::claim::Grant::new(target.iter().cloned(), None, add.iter().cloned(), del.iter().cloned(), [], state.heads())
            .ok_or_else(|| Error::User("a grant names someone, and commands given or taken away, not both".into()))?;
        self.put_claim(&Claim::Grant(grant))
    }

    /// Give or take away what devices of the user may do in their name
    /// (see `grants::State::serves`): a grant on the user's own key, which
    /// their root key signs, as only it may. Commands are under `/serve`.
    pub fn grant_devices(&self, root: &crate::keys::Key, genesis: &Link, devices: &[Link], add: &[String], del: &[String]) -> Result<Link> {
        let state = self.grant_state(genesis)?.ok_or_else(|| Error::User("this mesh's grants aren't here".into()))?;
        if let Some(command) = add.iter().chain(del).find(|command| !crate::claim::covers(crate::grants::SERVE, command)) {
            return Err(Error::User(format!("{command} isn't a device's to hold in its user's name: those are under {}", crate::grants::SERVE)));
        }
        let user = self.speaks_for(root)?;
        let grant = crate::claim::Grant::new(devices.iter().cloned(), Some(user), add.iter().cloned(), del.iter().cloned(), [], state.heads())
            .ok_or_else(|| Error::User("a grant names devices, and commands given or taken away, not both".into()))?;
        let claim = Claim::Grant(grant);
        self.put_block(&claim.block(), CidVersion::V1)?;
        self.sign_with(root, [claim.cid()])?;
        Ok(claim.cid())
    }

    /// Every grant here, with what makes each count elsewhere (see
    /// `grant_evidence`), as (CID, bytes), for another machine of the mesh.
    pub fn grant_blocks(&self, grants: &[Link], users: &[Link]) -> Result<Vec<(Link, Vec<u8>)>> {
        self.claim_blocks(&self.grant_evidence(grants, users)?)
    }

    /// These claims, whichever are here, as (CID, bytes).
    pub fn claim_blocks(&self, cids: &[Link]) -> Result<Vec<(Link, Vec<u8>)>> {
        let mut blocks = Vec::new();
        for cid in cids {
            if let Some(claim) = self.claim_at(cid.multihash())? {
                blocks.push((claim.cid(), claim.block().data().to_vec()));
            }
        }
        Ok(blocks)
    }

    /// The CIDs of these grants and of what makes each count elsewhere: the
    /// signs of it, and the certificates and revocations of the keys that
    /// signed them, and of every key `users` certified, so what they sign
    /// can be told to be theirs. None are read, as a sign among them may be
    /// megabytes, signing all an import claimed too.
    pub fn grant_evidence(&self, grants: &[Link], users: &[Link]) -> Result<Vec<Link>> {
        let mut pending = grants.iter().map(|cid| owned(cid.multihash())).collect::<Result<Vec<_>>>()?;
        if let Some(claims) = &self.claims {
            for key in claims.certified_by(users)? {
                pending.push(owned(key.multihash())?);
            }
        }
        let mut seen = std::collections::HashSet::new();
        let (precipitated, dissolved) = self.claims_following(&mut seen, pending, true)?;
        let mut cids: Vec<Link> = dissolved.iter().map(Claim::cid).collect();
        for key in precipitated {
            if self.is_claim(key.as_ref())? {
                cids.push(claims::claim_link(&key.to_bytes())?);
            }
        }
        cids.sort_by_key(Link::to_bytes);
        Ok(cids)
    }

    /// Revoke a device with the user's root key: a tomb of its certificate,
    /// which the root signs. What it signed in its sign `cutoff` or before
    /// it in its chain, and nothing else authorized has, is signed again,
    /// with this device's key, so it still counts; nothing else it signed
    /// does, whenever it says it was, and with no cutoff nothing it signed
    /// does. Returns how many were signed again.
    pub fn revoke(&self, root: &crate::keys::Key, device: &Link, cutoff: Option<&Link>) -> Result<usize> {
        self.revoke_trusting(root, device, cutoff.map_or(&[], std::slice::from_ref))
    }

    /// As `revoke`, with as many signs as a key's chains fork into, trusting
    /// each and those before it. The user's sealed root and root anchor stay
    /// kept whatever's trusted, signed here if this was all that kept them:
    /// there's no good in losing those, and no getting them back. Anchors
    /// the device served, whoever said so, aren't served by anyone now: a
    /// revoked device is no one to send what's asked of them to.
    pub fn revoke_trusting(&self, root: &crate::keys::Key, device: &Link, trusted: &[Link]) -> Result<usize> {
        let key = self.signer.as_ref().filter(|key| key.id() != *device).ok_or(Error::NoClaims)?;
        let node = crate::machine::node_of(device);
        let orphans: Vec<Link> = self.trusted_alone(device, trusted)?.into_iter().filter(|cid| !self.serves_node(cid, &node)).collect();
        let certificate = Claim::Device(crate::claim::Device::new([device.clone()]).ok_or(Error::NoClaims)?);
        let tomb = Claim::Tomb(Tomb::new([certificate.cid()]).ok_or(Error::NoClaims)?);
        self.put_block(&tomb.block(), CidVersion::V1)?;
        self.sign_with(root, [tomb.cid()])?;
        let count = orphans.len();
        self.sign_with(key, orphans)?;
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        for seal in self.sealed_keys()? {
            if !claims.kept(seal.multihash())? {
                self.keep(&seal)?;
            }
        }
        self.keep_root()?;
        for (anchor, _) in claims.served_by(&node)? {
            self.unserve_anchor(&anchor)?;
        }
        Ok(count)
    }

    /// Give this account a device key of its own, apart from the machine's
    /// (see `hk device split`): certify `device` with the root, and retract
    /// the certificate of the key signing now, signing again with `device`
    /// what it alone signed in its signs `trusted` or before them, so it
    /// still counts. Unlike revoking, what routes anchors to the machine
    /// still does, and is signed again too: it's still the machine serving
    /// them. Returns how many claims were signed again. Then it signs as
    /// the account with `device`.
    pub fn split(&mut self, root: &crate::keys::Key, device: crate::keys::Key, trusted: &[Link]) -> Result<usize> {
        let old = self.signer.as_ref().filter(|key| key.id() != device.id()).ok_or(Error::NoClaims)?.id();
        self.certify(root, &device.id())?;
        let orphans = self.trusted_alone(&old, trusted)?;
        let certificate = Claim::Device(crate::claim::Device::new([old]).ok_or(Error::NoClaims)?);
        let tomb = Claim::Tomb(Tomb::new([certificate.cid()]).ok_or(Error::NoClaims)?);
        self.put_block(&tomb.block(), CidVersion::V1)?;
        self.sign_with(root, [tomb.cid()])?;
        let count = orphans.len();
        self.sign_with(&device, orphans)?;
        self.act_for(self.uid, device)?;
        self.keep_root()?;
        Ok(count)
    }

    /// Whether a claim is one routing an anchor to this node.
    fn serves_node(&self, cid: &Link, node: &[u8]) -> bool {
        let claim = owned(cid.multihash()).and_then(|key| self.claim_at(key.as_ref()));
        matches!(claim, Ok(Some(Claim::Serve(serve))) if serve.node() == node)
    }

    /// What's signed by this key alone in these signs or before them.
    fn trusted_alone(&self, device: &Link, trusted: &[Link]) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut alone = std::collections::BTreeMap::new();
        for sign in trusted {
            for claim in claims.signed_only_by(device, sign)? {
                alone.insert(claim.to_bytes(), claim);
            }
        }
        Ok(alone.into_values().collect())
    }

    /// The claims which stop counting if a device's revoked trusting these
    /// signs: signed by it alone, not among what's trusted, nor what keeps the
    /// sealed root, the sealed next key or the root anchor, which are kept
    /// regardless. What
    /// routes an anchor to it stops counting whatever's trusted.
    pub fn revocation_costs(&self, device: &Link, trusted: &[Link]) -> Result<Vec<Claim>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let node = crate::machine::node_of(device);
        let trusted: std::collections::HashSet<Vec<u8>> = self.trusted_alone(device, trusted)?.iter().filter(|cid| !self.serves_node(cid, &node)).map(Link::to_bytes).collect();
        let mut always: std::collections::HashSet<Vec<u8>> = self.sealed_keys()?.iter().map(|cid| cid.multihash().to_bytes()).collect();
        always.extend(self.root_anchor()?.map(|root| root.multihash().to_bytes()));
        let mut costs = Vec::new();
        for cid in claims.signed_alone_by(device)? {
            if trusted.contains(&cid.to_bytes()) {
                continue;
            }
            if let Some(claim) = self.claim_at(owned(cid.multihash())?.as_ref())?
                && !(matches!(claim, Claim::Keep(_)) && claim.target().iter().any(|target| always.contains(&target.multihash().to_bytes())))
            {
                costs.push(claim);
            }
        }
        Ok(costs)
    }

    /// What a sign of a device's says: each claim, if it's here, and whether
    /// no other key that's authorized has signed it, or it's been retracted.
    pub fn signed_in(&self, device: &Link, sign: &Link) -> Result<Vec<SignedClaim>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let Some(Claim::Sign(sign)) = self.claim_at(owned(sign.multihash())?.as_ref())? else {
            return Ok(Vec::new());
        };
        let alone: std::collections::HashSet<Vec<u8>> = claims.signed_alone_by(device)?.iter().map(Link::to_bytes).collect();
        sign.signs().iter()
            .map(|cid| Ok(SignedClaim {
                cid: cid.clone(),
                claim: self.claim_at(owned(cid.multihash())?.as_ref())?,
                alone: alone.contains(&cid.to_bytes()),
                retracted: claims.retracted(cid)?,
            }))
            .collect()
    }

    /// Every device a certificate names, and whether it counts now.
    pub fn devices(&self) -> Result<Vec<(Link, bool)>> {
        self.claims.as_ref().map_or(Ok(Vec::new()), |claims| claims.devices())
    }

    /// The standard stores in one database, with no shards.
    pub fn standard(db: Db) -> Result<Self> {
        Self::with_shards(db, None)
    }

    /// The standard stores: in the catalog's database, ranges of files
    /// when that's where blocks came from, UnixFS nodes as rows, claims as
    /// rows, dag-cbor and dag-json as JSONB, git objects and deltas
    /// compressed; large blocks in the shards if
    /// there are any; and everything else as raw bytes in the database.
    pub fn with_shards(db: Db, shards: Option<ShardStore>) -> Result<Self> {
        let shards = shards.map(Rc::new);
        let offsets = Rc::new(OffsetStore::open(db.clone(), shards.clone())?);
        let claims = Rc::new(ClaimStore::open(db.clone())?);
        let stores: Vec<Box<dyn Store>> = vec![
            Box::new(Rc::clone(&offsets)),
            Box::new(UnixfsStore::open(db.clone())?),
            Box::new(Rc::clone(&claims)),
            Box::new(IpldStore::open(db.clone())?),
            Box::new(DeltaStore::open(db.clone())?),
            Box::new(RawStore::open(db.clone())?),
        ];
        let raw = stores.len().saturating_sub(1);
        let mut volumes = vec![Volume::sqlite("db", db.clone(), stores)?];
        let mut placement: Vec<_> = (0..raw).map(|store| (0, store)).collect();
        if let Some(shards) = &shards {
            volumes.push(Volume::flatfs("shards", Rc::clone(shards)));
            placement.push((1, 0));
        }
        placement.push((0, raw));
        let mut catalog = Self::with_volumes(db, volumes, placement)?;
        catalog.db.conn().execute_batch(
            "-- Every link in the repo, by the multihashes of the block it's in
             -- and the block it's to.
             CREATE VIEW IF NOT EXISTS links (source, target) AS
                 SELECT node, target FROM unixfs_links
                 UNION SELECT block, target FROM ipld_links
                 UNION SELECT c.claim, t.target FROM claim_targets t JOIN claims c ON c.id = t.claim
                     WHERE c.claim IS NOT NULL
                 UNION SELECT c.claim, g.into_ FROM group_claims g JOIN claims c ON c.id = g.id
                     WHERE c.claim IS NOT NULL
                 UNION SELECT source, target FROM refs;
             -- Changes made once to what's in a repo, by name, as made.
             CREATE TABLE IF NOT EXISTS migrations (
                 name TEXT PRIMARY KEY,
                 at INTEGER NOT NULL
             );",
        )?;
        catalog.migrate("mount points link to their anchors", Self::index_mount_points)?;
        catalog.keep_count_of_stored()?;
        catalog.db.conn().execute_batch(
            "-- Files and directories imported in place, by the anchor each is
             -- mounted on, and how they were imported, to import them again
             -- the same way when they change. Known only here: a path never
             -- enters the soup.
             CREATE TABLE IF NOT EXISTS mounts (
                 anchor BLOB PRIMARY KEY,
                 path BLOB UNIQUE NOT NULL,
                 chunk_size INTEGER NOT NULL,
                 width INTEGER NOT NULL,
                 hidden INTEGER NOT NULL,
                 overlay INTEGER NOT NULL DEFAULT 0
             );
             -- What an overlay mount says of paths beyond its work directory:
             -- that what's there is gone (cid NULL), or is a block already in
             -- the soup, as a rename leaves it, with the size its link says.
             CREATE TABLE IF NOT EXISTS overlay_marks (
                 anchor BLOB NOT NULL,
                 path BLOB NOT NULL,
                 cid BLOB,
                 tsize INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (anchor, path)
             ) WITHOUT ROWID;
             -- What an overlay's work directory and marks were last in step
             -- with: a value of its anchor, and the sets that said so, a
             -- space between their CIDs. What's committed replaces those, so
             -- what's since been set elsewhere isn't written over.
             CREATE TABLE IF NOT EXISTS overlay_bases (
                 anchor BLOB PRIMARY KEY,
                 value BLOB NOT NULL,
                 sets TEXT NOT NULL
             ) WITHOUT ROWID;
             -- Files of overlays being copied from what the anchor had as
             -- they're read and written, rather than all at once: the block
             -- each is from, how much of it's wanted, and which of its
             -- chunks are filled, a bit each. A chunk's marked filled before
             -- anything's written to it, so one that isn't is the anchor's
             -- still.
             CREATE TABLE IF NOT EXISTS overlay_partials (
                 anchor BLOB NOT NULL,
                 path BLOB NOT NULL,
                 base BLOB NOT NULL,
                 len INTEGER NOT NULL,
                 filled BLOB NOT NULL,
                 PRIMARY KEY (anchor, path)
             ) WITHOUT ROWID;",
        )?;
        if !catalog.db.conn().prepare("SELECT 1 FROM pragma_table_info('mounts') WHERE name = 'overlay'")?.exists([])? {
            catalog.db.conn().execute_batch("ALTER TABLE mounts ADD COLUMN overlay INTEGER NOT NULL DEFAULT 0")?;
        }
        catalog.offsets = Some(offsets);
        catalog.claims = Some(claims);
        catalog.shards = shards;
        catalog.migrate(KEPT_REACH, |catalog| catalog.claims.as_ref().map_or(Ok(()), |claims| claims.rebuild_kept()))?;
        catalog.migrate(KEPT_REACH_AGAIN, |catalog| catalog.claims.as_ref().map_or(Ok(()), |claims| claims.rebuild_kept()))?;
        catalog.migrate(SHARD_MODES, |catalog| catalog.shards.as_ref().map_or(Ok(0), |shards| shards.give_modes()))?;
        Ok(catalog)
    }

    /// A catalog whose only volume is its own database, holding these
    /// stores, offered blocks in order.
    pub fn new(db: Db, stores: Vec<Box<dyn Store>>) -> Result<Self> {
        let placement = (0..stores.len()).map(|store| (0, store)).collect();
        let volume = Volume::new("db", volume::db_label(&db)?, stores);
        Self::with_volumes(db, vec![volume], placement)
    }

    /// A catalog of volumes, offering blocks to their stores in the order
    /// given.
    pub fn with_volumes(db: Db, volumes: Vec<Volume>, placement: Vec<(usize, usize)>) -> Result<Self> {
        Self::schema(&db)?;
        if let Some(&(v, s)) = placement.iter().find(|&&(v, s)| volumes.get(v).is_none_or(|volume| volume.stores().get(s).is_none())) {
            return Err(Error::UnknownStore(format!("volume {v}, store {s}")));
        }
        let mut catalog = Self { db, volumes: Vec::new(), ids: Vec::new(), placement, offsets: None, shards: None, claims: None, signer: None, uid: rustix::process::getuid().as_raw(), quota: None, unsigned: std::cell::RefCell::default(), batching: 0, breathing: std::cell::Cell::new(None), lost_asked: std::cell::RefCell::default(), states: std::cell::RefCell::default(), views: std::cell::RefCell::default(), anchor_states: std::cell::RefCell::default(), fetcher: None, machine: None, missed: std::cell::RefCell::default(), commits: std::cell::RefCell::default(), guest: None, uses: std::cell::RefCell::new(uses::Uses::new(crate::config::TTL)), filesystems: Vec::new(), measured: std::cell::Cell::new(None), copying_here: None };
        for volume in volumes {
            catalog.attach(volume)?;
        }
        Ok(catalog)
    }

    fn schema(db: &Db) -> Result<()> {
        db.conn().execute_batch(
            "-- Every volume the catalog knows of, attached or not, by the
             -- label it carries: how to open it again, where it was last
             -- seen, and for a database, the latest of its generations
             -- caught up with.
             CREATE TABLE IF NOT EXISTS volumes (
                 id INTEGER PRIMARY KEY,
                 label BLOB UNIQUE NOT NULL,
                 name TEXT UNIQUE NOT NULL,
                 kind TEXT NOT NULL,
                 path BLOB,
                 cursor INTEGER NOT NULL DEFAULT 0
             );
             -- What each volume shares with others which could fail, taking
             -- them all: a disk, a machine, a building. Some are found where
             -- the volume was last seen, the rest said. Every volume also
             -- risks itself, which isn't written down.
             CREATE TABLE IF NOT EXISTS risks (
                 volume INTEGER NOT NULL REFERENCES volumes (id),
                 risk TEXT NOT NULL,
                 found INTEGER NOT NULL,
                 PRIMARY KEY (volume, risk)
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS forms (
                 id INTEGER PRIMARY KEY,
                 name TEXT UNIQUE NOT NULL
             );
             -- Where each block that's present is: which volumes, and in
             -- which form in each.
             CREATE TABLE IF NOT EXISTS blocks (
                 block INTEGER NOT NULL REFERENCES multihashes (id),
                 volume INTEGER NOT NULL REFERENCES volumes (id),
                 form INTEGER NOT NULL REFERENCES forms (id),
                 PRIMARY KEY (block, volume)
             ) WITHOUT ROWID;
             -- The links of blocks in stores which don't index their own,
             -- read from their bytes by codec. With the stores' own link
             -- tables, every link in the repo, for backreferences.
             CREATE TABLE IF NOT EXISTS refs (
                 source INTEGER NOT NULL REFERENCES multihashes (id),
                 target INTEGER NOT NULL REFERENCES multihashes (id),
                 PRIMARY KEY (source, target)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS refs_target ON refs (target);
             -- What was fetched from Amino and may be given back to its
             -- peers who ask for it: everything fetched there, but what was
             -- fetched to be kept to oneself. Never announced, only served.
             CREATE TABLE IF NOT EXISTS shared_fetches (
                 block INTEGER PRIMARY KEY REFERENCES multihashes (id)
             );",
        )?;
        db.conn().execute_batch(volume::BLOCK_CIDS)?;
        db.conn().execute_batch(&[uses::SCHEMA, words::UNREAD].concat())?;
        uses::migrate(db)?;
        let fresh = !db.conn().prepare("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'holdings'")?.exists([])?;
        db.conn().execute_batch(
            "-- Which of the host's accounts put each block here, by uid, and
             -- when last: added, fetched, or had from its mesh. A block is in
             -- an account's repo while it put it here within the grace
             -- period, or a keep or anchor that counts for its user holds it.
             CREATE TABLE IF NOT EXISTS holdings (
                 uid INTEGER NOT NULL,
                 block INTEGER NOT NULL REFERENCES multihashes (id) ON DELETE CASCADE,
                 since INTEGER NOT NULL,
                 size INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (uid, block)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS holdings_block ON holdings (block);",
        )?;
        if !db.conn().prepare("SELECT 1 FROM pragma_table_info('holdings') WHERE name = 'size'")?.exists([])? {
            db.conn().execute_batch("ALTER TABLE holdings ADD COLUMN size INTEGER NOT NULL DEFAULT 0")?;
        }
        // Whether another node's been found writing to a volume
        if !db.conn().prepare("SELECT 1 FROM pragma_table_info('volumes') WHERE name = 'shared'")?.exists([])? {
            db.conn().execute_batch("ALTER TABLE volumes ADD COLUMN shared INTEGER NOT NULL DEFAULT 0")?;
        }
        // From before holdings: everything here is its owner's
        if fresh {
            db.conn().execute(
                "INSERT OR IGNORE INTO holdings (uid, block, since) SELECT DISTINCT ?1, block, ?2 FROM blocks",
                params![rustix::process::getuid().as_raw(), i64::try_from(now()).unwrap_or(i64::MAX)],
            )?;
        }
        Ok(())
    }

    /// Record a volume as attached, as of where it's mounted now.
    fn attach(&mut self, volume: Volume) -> Result<usize> {
        let path = volume.path().map(path_bytes);
        // Only what's changed is written: opening a repo as it was leaves
        // it to whoever's writing, and doesn't wait for them
        let known: Option<(Id, String, String, Option<Vec<u8>>)> = self.db.conn()
            .prepare_cached("SELECT id, name, kind, path FROM volumes WHERE label = ?1")?
            .query_row([volume.label().as_slice()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .optional()?;
        let id: Id = match known {
            Some((id, name, kind, was)) if name == volume.name && kind == volume.kind() && (path.is_none() || path == was.as_deref()) => id,
            _ => self.db.conn()
                .prepare_cached(
                    "INSERT INTO volumes (label, name, kind, path) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (label) DO UPDATE SET
                         name = excluded.name, kind = excluded.kind, path = coalesce(excluded.path, path)
                     RETURNING id",
                )?
                .query_row(params![volume.label().as_slice(), volume.name, volume.kind(), path], |row| row.get(0))?,
        };
        self.found_risks(id, &volume)?;
        for store in volume.stores() {
            if !self.db.conn().prepare_cached("SELECT 1 FROM forms WHERE name = ?1")?.exists([store.name()])? {
                self.db.conn().execute("INSERT OR IGNORE INTO forms (name) VALUES (?1)", [store.name()])?;
            }
        }
        self.ids.push(id);
        self.volumes.push(volume);
        Ok(self.volumes.len().saturating_sub(1))
    }

    /// Say where an attached volume is mounted.
    fn locate(&mut self, volume: usize, path: &Path) -> Result<()> {
        let (Some(v), Some(&id)) = (self.volumes.get_mut(volume), self.ids.get(volume)) else {
            return Ok(());
        };
        let taken = std::mem::replace(v, Volume::new("", [0; 16], Vec::new()));
        *v = taken.at(path);
        let was: Option<Vec<u8>> = self.db.conn().prepare_cached("SELECT path FROM volumes WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
        if was.as_deref() != Some(path_bytes(path)) {
            self.db.conn()
                .prepare_cached("UPDATE volumes SET path = ?1 WHERE id = ?2")?
                .execute(params![path_bytes(path), id])?;
        }
        let Some(v) = self.volumes.get(volume) else {
            return Ok(());
        };
        self.found_risks(id, v)
    }

    /// Record the risks found of a volume where it's mounted now, in place
    /// of those found before. What's said stays.
    fn found_risks(&self, id: Id, volume: &Volume) -> Result<()> {
        if volume.path().is_none() {
            return Ok(());
        }
        let conn = self.db.conn();
        let known: Vec<(String, bool)> = conn
            .prepare_cached("SELECT risk, found FROM risks WHERE volume = ?1")?
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let found_still = known.iter().all(|(risk, found)| !found || volume.risks().contains(risk));
        let all_known = volume.risks().iter().all(|risk| known.iter().any(|(known, _)| known == risk));
        if found_still && all_known {
            return Ok(());
        }
        conn.prepare_cached("DELETE FROM risks WHERE volume = ?1 AND found")?.execute([id])?;
        let mut insert = conn.prepare_cached("INSERT OR IGNORE INTO risks (volume, risk, found) VALUES (?1, ?2, 1)")?;
        for risk in volume.risks() {
            insert.execute(params![id, risk])?;
        }
        Ok(())
    }

    /// A volume's id by name, attached or not.
    fn volume_id(&self, name: &str) -> Result<Id> {
        self.db.conn()
            .prepare_cached("SELECT id FROM volumes WHERE name = ?1")?
            .query_row([name], |row| row.get(0))
            .optional()?
            .ok_or_else(|| Error::Volume(format!("no volume is called {name:?}")))
    }

    /// Say that a volume shares a risk with whichever others are said or
    /// found to, such as the building it's in.
    pub fn add_risk(&self, name: &str, risk: &str) -> Result<()> {
        self.db.conn()
            .prepare_cached("INSERT INTO risks (volume, risk, found) VALUES (?1, ?2, 0) ON CONFLICT DO UPDATE SET found = 0")?
            .execute(params![self.volume_id(name)?, risk])?;
        Ok(())
    }

    /// Unsay a risk. One that's found can't be, since it would be found
    /// again.
    pub fn remove_risk(&self, name: &str, risk: &str) -> Result<()> {
        let id = self.volume_id(name)?;
        let found: Option<bool> = self.db.conn()
            .prepare_cached("SELECT found FROM risks WHERE volume = ?1 AND risk = ?2")?
            .query_row(params![id, risk], |row| row.get(0))
            .optional()?;
        match found {
            None => Err(Error::Volume(format!("{name} isn't said to risk {risk}"))),
            Some(true) => Err(Error::Volume(format!("{name} is found to risk {risk} where it's mounted; it would be found again"))),
            Some(false) => {
                self.db.conn().prepare_cached("DELETE FROM risks WHERE volume = ?1 AND risk = ?2")?.execute(params![id, risk])?;
                Ok(())
            },
        }
    }

    /// Every volume's risks, by volume name, and whether each was found
    /// rather than said.
    pub fn risk_list(&self) -> Result<Vec<(String, String, bool)>> {
        let mut stmt = self.db.conn().prepare(
            "SELECT v.name, r.risk, r.found FROM risks r JOIN volumes v ON v.id = r.volume ORDER BY v.id, r.risk",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A volume's risks, itself included.
    fn risks(&self, id: Id) -> Result<Vec<String>> {
        let mut risks: Vec<String> = self.db.conn()
            .prepare_cached("SELECT risk FROM risks WHERE volume = ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let label: Vec<u8> = self.db.conn().prepare_cached("SELECT label FROM volumes WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
        risks.push(volume_risk(&label));
        Ok(risks)
    }

    /// Attach every volume found where it was last seen, carrying its
    /// label. Those which aren't stay known, but unattached.
    fn attach_known(&mut self) -> Result<()> {
        type Known = (Id, Vec<u8>, String, String, Vec<u8>);
        let known: Vec<Known> = self.db.conn()
            .prepare("SELECT id, label, name, kind, path FROM volumes WHERE path IS NOT NULL")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, label, name, kind, path) in known {
            let Ok(label) = volume::Label::try_from(label) else {
                continue;
            };
            if self.ids.contains(&id) {
                continue;
            }
            let path = path_from(&path);
            let volume = match kind.as_str() {
                "flatfs" => ShardStore::attach(self.db.clone(), &path, label)?.map(|mut shards| {
                    shards.threshold = None;
                    Volume::flatfs(name, Rc::new(shards))
                }),
                "db" => Volume::open_sqlite(name, &path, Some(label))?,
                _ => None,
            };
            if let Some(volume) = volume {
                self.attach(volume)?;
            }
        }
        Ok(())
    }

    /// Add a flatfs directory as a volume, to keep copies of any block in.
    /// Returns the attached volumes it shares risks with, and which.
    pub fn add_volume(&mut self, name: &str, dir: &Path) -> Result<Vec<(String, Vec<String>)>> {
        let mut shards = ShardStore::open(self.db.clone(), dir)?;
        shards.threshold = None;
        self.add(name, Volume::flatfs(name, Rc::new(shards)))
    }

    /// Add a database file as a volume, made one if it isn't yet. It
    /// holds blocks in the forms the catalog's own database does, but for
    /// files kept in place, and another node may write to it too.
    pub fn add_sqlite_volume(&mut self, name: &str, path: &Path) -> Result<Vec<(String, Vec<String>)>> {
        let volume = Volume::open_sqlite(name, path, None)?.ok_or_else(|| Error::Volume(format!("can't open {}", path.display())))?;
        self.add(name, volume)
    }

    fn add(&mut self, name: &str, volume: Volume) -> Result<Vec<(String, Vec<String>)>> {
        if name == crate::config::DEFAULT_VOLUME {
            return Err(Error::Volume(format!("{name:?} is what config.toml calls the repo's own database and shards")));
        }
        if self.volumes.iter().any(|attached| attached.label() == volume.label()) {
            let path = volume.path().map(|path| path.display().to_string()).unwrap_or_default();
            return Err(Error::Volume(format!("{path} is already attached")));
        }
        let taken = self.db.conn()
            .prepare_cached("SELECT 1 FROM volumes WHERE name = ?1 AND label != ?2")?
            .exists(params![name, volume.label().as_slice()])?;
        if taken {
            return Err(Error::Volume(format!("a volume is already called {name:?}")));
        }
        let v = self.attach(volume)?;
        self.catch_up()?;
        let id = self.ids.get(v).copied().unwrap_or_default();
        let risks = self.risks(id)?;
        let mut shared = Vec::new();
        for (other, volume) in self.ids.iter().zip(&self.volumes) {
            let common: Vec<String> = self.risks(*other)?.into_iter().filter(|risk| *other != id && risks.contains(risk)).collect();
            if !common.is_empty() {
                shared.push((volume.name.clone(), common));
            }
        }
        Ok(shared)
    }

    /// Catch up, as a catalog's opened, unless it would mean waiting for
    /// a writer: what's missed is caught up with next time, and a writer
    /// that's long at it, keeping shards busy as it adds to them, mustn't
    /// keep anything from being read.
    pub fn catch_up_if_free(&self) -> Result<()> {
        self.db.set_wait(CATCH_UP_WAIT);
        let caught_up = self.catch_up();
        self.db.set_wait(WRITER_WAIT);
        match caught_up {
            Err(e) if e.is_busy() => Ok(()),
            other => other.map(drop),
        }
    }

    /// How long this catalog waits for other writers, from now on. What
    /// can't try again later would rather wait for longer.
    pub fn wait_for_writers(&self, wait: std::time::Duration) -> Result<()> {
        self.db.set_wait(wait);
        for volume in 0..self.volumes.len() {
            if let Some(db) = self.foreign_db(volume) {
                db.set_wait(wait);
            }
        }
        Ok(())
    }

    /// Whether a volume is a database other than the catalog's own, which
    /// others may write to.
    fn foreign_db(&self, volume: usize) -> Option<&Db> {
        self.volumes.get(volume)?.db().filter(|db| !Rc::ptr_eq(&db.0, &self.db.0))
    }

    /// The catalog's own volume, if it's one: its database.
    fn own(&self) -> Option<usize> {
        self.volumes.iter().position(|volume| volume.db().is_some_and(|db| Rc::ptr_eq(&db.0, &self.db.0)))
    }

    /// Every volume the catalog knows of.
    pub fn volume_list(&self) -> Result<Vec<VolumeInfo>> {
        let mut stmt = self.db.conn().prepare(
            "SELECT v.id, v.name, v.kind, v.path, v.label, (SELECT count(*) FROM blocks b WHERE b.volume = v.id)
             FROM volumes v ORDER BY v.id",
        )?;
        let rows = stmt.query_map([], |row| Ok((
            row.get::<_, Id>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<Vec<u8>>>(3)?,
            row.get::<_, Vec<u8>>(4)?,
            row.get::<_, i64>(5)?,
        )))?;
        rows.map(|row| {
            let (id, name, kind, path, label, blocks) = row?;
            Ok(VolumeInfo {
                name,
                kind,
                path: path.map(|path| path_from(&path)),
                label,
                attached: self.ids.contains(&id),
                blocks: u64::try_from(blocks).unwrap_or_default(),
            })
        })
        .collect()
    }

    /// Bring placement up to date with what attached volumes gained and
    /// lost without the catalog hearing of it, such as by another node
    /// writing to a shared one. Returns how many placements were added
    /// and removed.
    pub fn catch_up(&self) -> Result<(usize, usize)> {
        let (mut added, mut removed) = (0usize, 0usize);
        for (v, volume) in self.volumes.iter().enumerate() {
            if let Some(db) = self.foreign_db(v) {
                let (more, fewer) = self.db.reading_first(|| self.catch_up_db(v, db))?;
                added = added.saturating_add(more);
                removed = removed.saturating_add(fewer);
                continue;
            }
            // A store looks with no transaction open, as each look may be
            // a round trip, and hands on what changed in the transaction
            // recording it
            for store in volume.stores() {
                store.catch_up(&mut |changes| {
                    let (more, fewer) = self.take_changes(v, store.as_ref(), &changes)?;
                    added = added.saturating_add(more);
                    removed = removed.saturating_add(fewer);
                    Ok(())
                })?;
            }
        }
        Ok((added, removed))
    }

    /// Place what a store on volume `v` gained without being told, and
    /// unplace what it lost. Returns how many placements were added and
    /// removed.
    fn take_changes(&self, v: usize, store: &dyn Store, changes: &Changes) -> Result<(usize, usize)> {
        let (mut added, mut removed) = (0usize, 0usize);
        for key in &changes.added {
            let id = self.db.intern(key.as_ref())?;
            // A dissolved claim carried here is read, never
            // placed: it's its CID, so it's anyone's
            if key.code() == IDENTITY {
                self.index_found_claim(store, id, key.as_ref())?;
                continue;
            }
            if self.record(id, &(v, store.name().to_owned()))? {
                added = added.saturating_add(1);
                if store.refs().is_none() {
                    self.reindex_links(store, id, key.as_ref())?;
                }
                self.index_found_claim(store, id, key.as_ref())?;
                self.found_writer(v)?;
            }
        }
        for key in &changes.removed {
            if let Some(id) = self.db.lookup(key.as_ref())? {
                removed = removed.saturating_add(self.unrecord(id, v)?);
            }
        }
        Ok((added, removed))
    }

    /// Catch up with a database volume, from the generation after the
    /// last caught up with. Structure is also kept in the catalog's own
    /// database if it can be, so it's queried there, and so a tomb takes
    /// effect; it's what the catalog is for.
    fn catch_up_db(&self, v: usize, db: &Db) -> Result<(usize, usize)> {
        let Some(&volume) = self.ids.get(v) else {
            return Ok((0, 0));
        };
        let conn = self.db.conn();
        let cursor: i64 = conn.prepare_cached("SELECT cursor FROM volumes WHERE id = ?1")?.query_row([volume], |row| row.get(0))?;
        let changes: Vec<(String, Vec<u8>, bool, i64)> = db.conn()
            .prepare_cached(
                "SELECT g.form, m.multihash, g.present, g.generation FROM generations g
                 JOIN multihashes m ON m.id = g.block
                 WHERE g.generation > ?1 ORDER BY g.generation",
            )?
            .query_map([cursor], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let (mut added, mut removed, mut latest) = (0usize, 0usize, cursor);
        for (form, key, present, generation) in changes {
            latest = latest.max(generation);
            let key = decode_key("router", &key)?;
            let id = self.db.intern(key.as_ref())?;
            if !present {
                // Only if it's gone from the form it was known in, since it
                // may have moved
                let gone = conn
                    .prepare_cached("DELETE FROM blocks WHERE block = ?1 AND volume = ?2 AND form = (SELECT id FROM forms WHERE name = ?3)")?
                    .execute(params![id, volume, form])?;
                if gone > 0 {
                    removed = removed.saturating_add(gone);
                    self.forget_links(id)?;
                }
                continue;
            }
            if !self.record(id, &(v, form.clone()))? {
                continue;
            }
            added = added.saturating_add(1);
            self.found_writer(v)?;
            let mut stmt = db.conn().prepare_cached(
                "SELECT c.prefix FROM block_cids c JOIN multihashes m ON m.id = c.block WHERE m.multihash = ?1",
            )?;
            let prefixes: Vec<Vec<u8>> = stmt.query_map([key.to_bytes()], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
            let mut insert = conn.prepare_cached("INSERT OR IGNORE INTO block_cids (block, prefix) VALUES (?1, ?2)")?;
            for prefix in &prefixes {
                insert.execute(params![id, prefix])?;
            }
            if !self.keep_structure(id, key.as_ref(), &form)? {
                self.reindex_links(self.named(&(v, form))?, id, key.as_ref())?;
            }
        }
        // Dissolved claims, stamped by row
        let rows: Vec<(Id, i64)> = db.conn()
            .prepare_cached("SELECT claim, generation FROM claim_generations WHERE generation > ?1 ORDER BY generation")?
            .query_map([cursor], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if let (Some(claims), false) = (&self.claims, rows.is_empty()) {
            let theirs = ClaimStore::open(db.clone())?;
            for (row, generation) in rows {
                latest = latest.max(generation);
                let Some(claim) = theirs.dissolved_row(row)? else {
                    continue;
                };
                if !claims.has_dissolved(&claim)? {
                    self.put_block(&claim.block(), CidVersion::V1)?;
                    added = added.saturating_add(1);
                }
            }
        }
        conn.prepare_cached("UPDATE volumes SET cursor = ?1 WHERE id = ?2")?.execute([latest, volume])?;
        Ok((added, removed))
    }

    /// Put dissolved claims on a volume, returning how many it didn't
    /// have: as rows in a database volume's claims, or as files named by
    /// their CIDs in shards, which catching up reads back as claims.
    fn copy_dissolved(&self, v: usize, dissolved: &[Claim]) -> Result<usize> {
        let Some(db) = self.foreign_db(v) else {
            let Some(volume) = self.volumes.get(v).filter(|_| Some(v) != self.own()) else {
                return Ok(0);
            };
            let mut copied = 0usize;
            for claim in dissolved {
                let block = claim.block();
                if let Some(store) = volume.stores().iter().find(|store| store.name() != "offset")
                    && !store.has(block.cid().multihash())?
                    && store.put(&block)? == Put::Stored
                {
                    copied = copied.saturating_add(1);
                }
            }
            return Ok(copied);
        };
        if self.volumes.get(v).and_then(|volume| volume.form("claims")).is_none() {
            return Ok(0);
        }
        let theirs = ClaimStore::open(db.clone())?;
        let mut copied = 0usize;
        for claim in dissolved {
            if !theirs.has_dissolved(claim)? && theirs.put(&claim.block())? == Put::Stored {
                copied = copied.saturating_add(1);
            }
        }
        Ok(copied)
    }

    /// The claims about a block, as multihashes: identities for dissolved
    /// ones.
    fn claims_about(&self, key: Key<'_>) -> Result<Vec<Multihash>> {
        self.claims.as_ref().map_or_else(|| Ok(Vec::new()), |claims| claims.backrefs(key))
    }

    /// Keep a copy of a block from another volume in the catalog's own,
    /// if the catalog keeps that form there and it isn't bulk. Returns
    /// whether it's there now, links indexed.
    fn keep_structure(&self, id: Id, key: Key<'_>, form: &str) -> Result<bool> {
        let Some(own) = self.own() else {
            return Ok(false);
        };
        let bulk = self.placement.last().and_then(|&(v, s)| self.volumes.get(v)?.stores().get(s)).map(|store| store.name());
        if bulk == Some(form) {
            return Ok(false);
        }
        let Some(store) = self.volumes.get(own).and_then(|volume| volume.form(form)) else {
            return Ok(false);
        };
        let Some(block) = self.readable(key)? else {
            return Ok(false);
        };
        if store.put(&block)? != Put::Stored {
            return Ok(false);
        }
        self.record(id, &(own, form.to_owned()))?;
        Ok(true)
    }

    /// Take a claim into the claim index if it lacks it, as when the claim's
    /// held on a volume another node wrote it to. The claim index is what
    /// says what's kept, tagged and signed, so a claim held anywhere is to
    /// be read there. Whether it was taken in.
    fn index_claim(&self, id: Id, block: &Block) -> Result<bool> {
        let (Some(claims), Some(own)) = (&self.claims, self.own()) else {
            return Ok(false);
        };
        if block.cid().codec() != crate::cid::DAG_CBOR_CODEC || claims.has(block.cid().multihash())? || Claim::parse(block.data()).is_none() {
            return Ok(false);
        }
        if claims.put(block)? != Put::Stored {
            return Ok(false);
        }
        if block.cid().hashcode() != IDENTITY {
            self.record(id, &(own, claims.name().to_owned()))?;
            claims.arrived(id)?;
        }
        Ok(true)
    }

    /// Put the claims about a block on a volume it's been copied to, so
    /// that what the volume holds is kept, tagged and named there too, and
    /// a catalog rebuilt from it alone knows as much (see
    /// `index_found_claim`). A dissolved claim goes as a file named by its
    /// CID, or as a row where the volume has a claims form; it's never a
    /// placement, being anyone's. Claims are a few hundred bytes, so
    /// they're not weighed against the space.
    ///
    /// Put with no transaction open, as on a remote volume each is an
    /// upload, which every other writer would wait out: returns the
    /// placements to record, in the transaction recording the block's.
    pub(crate) fn carry_claims(&self, key: Key<'_>, v: usize) -> Result<Vec<(Id, Placement)>> {
        let mut seen = std::iter::once(key.to_bytes()).collect();
        let (precipitated, dissolved) = self.claims_following(&mut seen, self.claims_about(key)?, true)?;
        let mut placed = Vec::new();
        for claim in precipitated {
            if let (Some(id), Some(block)) = (self.db.lookup(claim.as_ref())?, self.readable(claim.as_ref())?)
                && !self.placements(claim.as_ref())?.iter().any(|&(held, _)| held == v)
                && let Some(store) = self.put_into(v, &block)?
            {
                placed.push((id, (v, store)));
            }
        }
        self.copy_dissolved(v, &dissolved)?;
        Ok(placed)
    }

    /// Index a block found on a volume as a claim, if it's a small one that
    /// is: claims are only ever dag-cbor, so that's the CID it's read as.
    fn index_found_claim(&self, store: &dyn Store, id: Id, key: Key<'_>) -> Result<()> {
        if self.claims.is_none() || store.size_of(key)?.is_none_or(|size| size > FOUND_CLAIM_MAX) {
            return Ok(());
        }
        let Some(data) = store.get(key)? else {
            return Ok(());
        };
        let cid = Cidv1::new(crate::cid::DAG_CBOR_CODEC, decode_key("router", &key.to_bytes())?);
        let Ok(block) = Block::verify(cid, data.into_boxed_slice()) else {
            return Ok(());
        };
        if self.index_claim(id, &block)? {
            self.db.conn()
                .prepare_cached("INSERT OR IGNORE INTO block_cids (block, prefix) VALUES (?1, ?2)")?
                .execute(params![id, cid_prefix(block.cid(), CidVersion::V1)])?;
        }
        Ok(())
    }

    /// Note that another node writes to a volume: catching up found a
    /// block on it this catalog didn't put there, so it's shared, as a NAS
    /// two nodes mount, and its copies aren't this node's alone to let go
    /// of. Not the repo's own volumes, which only its processes write. A
    /// volume carried from elsewhere counts too, which only costs room.
    fn found_writer(&self, v: usize) -> Result<()> {
        if Some(v) == self.own() || self.volumes.get(v).is_some_and(|volume| volume.name == "shards") {
            return Ok(());
        }
        if let Some(&id) = self.ids.get(v) {
            self.db.conn().prepare_cached("UPDATE volumes SET shared = 1 WHERE id = ?1 AND NOT shared")?.execute([id])?;
        }
        Ok(())
    }

    /// Forget a block's placement in a volume, returning how many there
    /// were. Its links are forgotten with its last placement.
    fn unrecord(&self, id: Id, volume: usize) -> Result<usize> {
        let Some(&volume) = self.ids.get(volume) else {
            return Ok(0);
        };
        let removed = self.db.conn().prepare_cached("DELETE FROM blocks WHERE block = ?1 AND volume = ?2")?.execute([id, volume])?;
        self.forget_links(id)?;
        Ok(removed)
    }

    /// Forget the links read from a block, and its uses, if it's nowhere
    /// any more.
    fn forget_links(&self, id: Id) -> Result<()> {
        let conn = self.db.conn();
        if !conn.prepare_cached("SELECT 1 FROM blocks WHERE block = ?1")?.exists([id])? {
            uses::forget(&self.db, id)?;
            conn.prepare_cached("DELETE FROM refs WHERE source = ?1")?.execute([id])?;
        }
        Ok(())
    }

    /// The catalog's database, for others to keep what concerns its blocks
    /// beside them.
    pub const fn db(&self) -> &Db {
        &self.db
    }

    /// Structure which arrived in the catalog's own database after a
    /// generation, in the order it did: UnixFS nodes, IPLD and claims,
    /// dissolved claims included, up to `limit` of them. Returns their CIDs
    /// and the latest generation read, to read on from.
    pub fn structure_since(&self, generation: i64, limit: usize) -> Result<(Vec<Link>, i64)> {
        let conn = self.db.conn();
        if !conn.prepare_cached("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'generations'")?.exists([])? {
            return Ok((Vec::new(), generation));
        }
        let rows: Vec<(i64, bool, Id)> = conn
            .prepare_cached(
                "SELECT generation, 0, block FROM generations
                     WHERE generation > ?1 AND present AND form IN ('unixfs', 'claims', 'ipld')
                 UNION ALL SELECT generation, 1, claim FROM claim_generations WHERE generation > ?1
                 ORDER BY 1 LIMIT ?2",
            )?
            .query_map(params![generation, i64::try_from(limit).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut latest = generation;
        let mut found = Vec::new();
        for (stamp, dissolved, id) in rows {
            latest = latest.max(stamp);
            if dissolved {
                if let Some(claim) = self.claims.as_ref().map(|claims| claims.dissolved_row(id)).transpose()?.flatten() {
                    found.push(claim.cid());
                }
                continue;
            }
            let bytes: Vec<u8> = conn.prepare_cached("SELECT multihash FROM multihashes WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
            let key = decode_key("router", &bytes)?;
            found.extend(self.cids(key.as_ref())?.into_iter().next());
        }
        Ok((found, latest))
    }

    /// The catalog's latest generation, of blocks or dissolved claims:
    /// changed whenever anything's written, by any process.
    pub fn generation(&self) -> Result<i64> {
        volume::generation(&self.db)
    }

    /// Blocks here whose multihashes were first known after `after`, by
    /// their ids, which only grow: what's arrived, mostly, since a block is
    /// usually known first when it's put. Up to `limit` of them, and the
    /// latest id read, to read on from.
    pub fn fresh_since(&self, after: Id, limit: usize) -> Result<(Vec<Multihash>, Id)> {
        let rows: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT b.block, m.multihash FROM blocks b JOIN multihashes m ON m.id = b.block
                 WHERE b.block > ?1 ORDER BY b.block LIMIT ?2",
            )?
            .query_map(params![after, i64::try_from(limit).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let latest = rows.last().map_or(after, |&(id, _)| id);
        let keys = rows.into_iter().map(|(_, bytes)| decode_key("router", &bytes)).collect::<Result<_>>()?;
        Ok((keys, latest))
    }

    /// How many blocks are here.
    pub fn block_count(&self) -> Result<u64> {
        let count: i64 = self.db.conn().prepare_cached("SELECT count(DISTINCT block) FROM blocks")?.query_row([], |row| row.get(0))?;
        Ok(u64::try_from(count).unwrap_or_default())
    }

    /// Up to `k` blocks here, chosen at random: each the first at or after
    /// a random id, so a block after a gap in the ids is likelier, which is
    /// fine for sampling.
    pub fn sample(&self, k: usize) -> Result<Vec<Multihash>> {
        let conn = self.db.conn();
        let (lo, hi): (Option<Id>, Option<Id>) = conn.prepare_cached("SELECT min(block), max(block) FROM blocks")?.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let (Some(lo), Some(hi)) = (lo, hi) else {
            return Ok(Vec::new());
        };
        let span = u64::try_from(hi.saturating_sub(lo)).unwrap_or_default().saturating_add(1);
        let mut found = std::collections::BTreeMap::new();
        let mut stmt = conn.prepare_cached(
            "SELECT m.multihash FROM blocks b JOIN multihashes m ON m.id = b.block WHERE b.block >= ?1 ORDER BY b.block LIMIT 1",
        )?;
        // Twice as many tries as wanted, since some land on the same block
        for _ in 0..k.saturating_mul(2) {
            if found.len() >= k {
                break;
            }
            let mut bytes = [0u8; 8];
            getrandom::getrandom(&mut bytes).map_err(io::Error::from)?;
            let offset = u64::from_le_bytes(bytes).checked_rem(span).unwrap_or_default();
            let at = lo.saturating_add(i64::try_from(offset).unwrap_or_default());
            if let Some(bytes) = stmt.query_row([at], |row| row.get::<_, Vec<u8>>(0)).optional()? {
                let key = decode_key("router", &bytes)?;
                found.insert(bytes, key);
            }
        }
        Ok(found.into_values().collect())
    }

    /// The labels of the repo's own volumes and those that take copies:
    /// those whose copies this node can let go of.
    pub fn own_labels(&self) -> Result<Vec<Vec<u8>>> {
        Ok(self.droppable_volumes()?.into_iter().filter_map(|v| Some(self.volumes.get(v)?.label().to_vec())).collect())
    }

    /// The volumes this node may let go of copies on, as trim does: its
    /// own and those taking copies, but for any another member's been
    /// seen holding copies on, a volume both mount, whose copies are
    /// theirs too. Collection asks every member, so it may.
    pub(crate) fn droppable_volumes(&self) -> Result<Vec<usize>> {
        let mut volumes = self.own_volumes();
        let mut written = self.db.conn().prepare_cached("SELECT shared FROM volumes WHERE id = ?1")?;
        let mut others = Vec::new();
        for &v in &volumes {
            if let Some(&id) = self.ids.get(v)
                && written.query_row([id], |row| row.get::<_, bool>(0)).optional()?.unwrap_or(false)
            {
                others.push(v);
            }
        }
        volumes.retain(|v| !others.contains(v));
        let sighted = self.db.conn().prepare_cached("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sightings'")?.exists([])?;
        if sighted {
            let mut seen = self.db.conn().prepare_cached("SELECT 1 FROM sightings WHERE label = ?1 LIMIT 1")?;
            let mut shared = Vec::new();
            for &v in &volumes {
                if let Some(volume) = self.volumes.get(v)
                    && seen.exists([volume.label().as_slice()])?
                {
                    shared.push(v);
                }
            }
            volumes.retain(|v| !shared.contains(v));
        }
        Ok(volumes)
    }

    /// Where a leaf is in the repo's own volumes, if every copy there can
    /// be let go of: a block with no links, under every CID it's had, in
    /// stores which can remove it, or as ranges only of files the repo
    /// keeps. Structure stays, being small and what's queried. `own` is
    /// what `droppable_volumes` says, worked out once for a batch, as it
    /// looks through every sighting.
    fn droppable(&self, key: Key<'_>, own: &[usize]) -> Result<Option<Vec<Placement>>> {
        if key.code() == IDENTITY || self.cids(key)?.iter().any(|cid| cid.codec() != crate::cid::RAW_CODEC) {
            return Ok(None);
        }
        let placed: Vec<Placement> = self.placements(key)?.into_iter().filter(|(v, _)| own.contains(v)).collect();
        if placed.is_empty() {
            return Ok(None);
        }
        if placed.iter().any(|(_, form)| form == "offset") && !self.offsets.as_ref().is_some_and(|offsets| offsets.only_kept(key).unwrap_or(false)) {
            return Ok(None);
        }
        Ok(Some(placed))
    }

    /// Whether a block is structure this node holds in the catalog's own
    /// database, where it stays as the index: any other copies of it here
    /// are extra, as second copies of leaves are.
    pub fn structure_here(&self, key: Key<'_>) -> Result<bool> {
        let Some(own) = self.own() else {
            return Ok(false);
        };
        Ok(key.code() != IDENTITY && self.placements(key)?.iter().any(|&(v, ref form)| v == own && form != "raw"))
    }

    /// The label of the catalog's own database, the default volume's.
    pub fn index_label(&self) -> Option<Vec<u8>> {
        self.own().and_then(|own| self.volumes.get(own)).map(|volume| volume.label().to_vec())
    }

    /// Whether this node could let go of its own copies of a block, on
    /// these of `droppable_volumes`.
    pub fn can_drop(&self, key: Key<'_>, own: &[usize]) -> Result<bool> {
        Ok(self.droppable(key, own)?.is_some())
    }

    /// Note a leaf read for this node's own ends (see `uses`), writing
    /// what's noted if it's been a while.
    pub fn note_use(&self, cid: &Link) {
        self.noted(cid, None);
    }

    /// Note a block served to a peer on Amino, by its id, weighing that
    /// peer's credit, and leasing it by that (see `uses`).
    pub fn note_served(&self, cid: &Link, peer: &[u8], credit: f64) {
        self.noted(cid, Some((peer, credit)));
    }

    fn noted(&self, cid: &Link, by: Option<(&[u8], f64)>) {
        // Only leaves are used here; anything's served
        if (by.is_none() && cid.codec() != crate::cid::RAW_CODEC) || cid.hashcode() == IDENTITY {
            return;
        }
        let mut uses = self.uses.borrow_mut();
        uses.note(cid.multihash().to_bytes(), by);
        if uses.due() {
            // Uses are worth keeping, not failing a read for
            let _ = uses.flush(&self.db, false);
        }
    }

    /// Write the uses noted, if nothing else is writing.
    pub fn write_uses(&self) -> Result<()> {
        self.uses.borrow_mut().flush(&self.db, false)
    }

    /// Write the uses noted if they've waited long enough, for a catalog
    /// that's long open, whose uses may stop coming.
    pub fn write_uses_due(&self) -> Result<()> {
        let mut uses = self.uses.borrow_mut();
        if uses.due() { uses.flush(&self.db, false) } else { Ok(()) }
    }

    /// How long a use takes to fade: the ttl the repo's configured with.
    pub fn use_life(&self) -> std::time::Duration {
        self.uses.borrow().life()
    }

    /// What a block's worth here for being used here, `ℓ`: about how many
    /// times it's read in a ttl, lately.
    pub fn use_value(&self, key: Key<'_>) -> Result<f64> {
        Ok(self.use_values(key)?.here)
    }

    /// What a block's worth for being used: here, `ℓ`, and to Amino's
    /// peers, by their credit; and whether what they've asked holds it.
    pub fn use_values(&self, key: Key<'_>) -> Result<uses::Values> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(uses::Values::default());
        };
        let life = self.uses.borrow().life();
        uses::values(&self.db, id, life)
    }

    /// Whether what Amino's peers have asked of a block holds it from
    /// collection still: its lease (see `uses`).
    pub fn leased(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.use_values(key)?.leased)
    }

    /// Mark whether trim found a block held only for the public.
    pub fn mark_public(&self, key: Key<'_>, public: bool) -> Result<()> {
        self.db.lookup(key)?.map_or(Ok(()), |id| uses::mark_public(&self.db, id, public))
    }

    /// The bytes held here only for the public, as trim last found them.
    pub fn public_bytes(&self) -> Result<u64> {
        uses::public_bytes(&self.db)
    }

    /// The next `n` blocks here of a walk from the least wanted up, never
    /// wanted first: what trim looks at next. What's wanted is what's used
    /// here, `ℓ`, and what's served to Amino's peers, by their credit,
    /// together: they're in the same units, a use or a serve a life, so one
    /// order does for the node's own copies and the public's. See
    /// `uses::walk`.
    pub fn least_used(&self, walk: &mut uses::Walk, n: usize) -> Result<Vec<Multihash>> {
        uses::walk(&self.db, walk, n)?.into_iter().map(|(_, bytes)| decode_key("router", &bytes)).collect()
    }

    /// Let go of a leaf's copies in the repo's own volumes, returning the
    /// bytes freed, or None if they can't all be let go of. See
    /// `drop_all`.
    pub fn drop_copies(&self, key: Key<'_>) -> Result<Option<u64>> {
        let dropping = self.drop_all(&[owned(key)?])?;
        Ok((!dropping.dropped.is_empty()).then_some(dropping.freed))
    }

    /// Let go of the copies in the repo's own volumes of whichever of
    /// these leaves can all be let go of. Copies on other volumes stay.
    /// Whether the mesh can spare them is for the caller to know.
    ///
    /// What's left of a kept file its leaves go from stays where it is,
    /// with holes where they were (see `shards`), so letting one go costs
    /// no more the bigger the file. Where files can't have holes, or in a
    /// transaction, which might yet be undone, what's left becomes blocks
    /// of their own first, and the kept file goes.
    pub fn drop_all(&self, keys: &[Multihash]) -> Result<Dropping> {
        let own = self.droppable_volumes()?;
        self.let_go(keys, |catalog, key| catalog.droppable(key, &own))
    }

    /// Where a block is in the repo's own volumes, if it's one garbage
    /// collection could let go of, in stores which can remove it. A claim
    /// is, once nothing it's about is left (see `claim_collectable`); a
    /// dissolved one is in no volume, but rows of the claim store.
    fn collectable(&self, key: Key<'_>) -> Result<Option<Vec<Placement>>> {
        let own = self.own_volumes();
        if let Some(claims) = &self.claims
            && let Some((id, kind)) = claims.row_of(key)?
        {
            if !self.claim_collectable(id, &kind)? {
                return Ok(None);
            }
            return Ok(Some(self.placements(key)?.into_iter().filter(|(v, form)| own.contains(v) && form == "claims").collect()));
        }
        if key.code() == IDENTITY {
            return Ok(None);
        }
        let placed: Vec<Placement> = self.placements(key)?.into_iter().filter(|(v, _)| own.contains(v)).collect();
        if placed.is_empty() || placed.iter().any(|(_, form)| form == "claims") {
            return Ok(None);
        }
        if placed.iter().any(|(_, form)| form == "offset") && !self.offsets.as_ref().is_some_and(|offsets| offsets.only_kept(key).unwrap_or(false)) {
            return Ok(None);
        }
        Ok(Some(placed))
    }

    pub fn can_collect(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.collectable(key)?.is_some())
    }

    /// Whether a claim, by its row, has nothing left to say: it's
    /// retracted, or everything it's about is gone (see `gone`). Claims
    /// about keys and access, `device`, `name` and `grant`, never are, nor
    /// so the tombs revoking them. See the wiki's "Replication and
    /// Retention", "Collecting claims".
    fn claim_collectable(&self, id: Id, kind: &str) -> Result<bool> {
        let Some(claims) = &self.claims else {
            return Ok(false);
        };
        if matches!(kind, "device" | "name" | "grant") {
            return Ok(false);
        }
        if claims.retracted_row(id)? {
            return Ok(true);
        }
        // A sign can be of hundreds of thousands, asked about again as each
        // goes: one claim still here settles it, without reading the rest
        if claims.about_a_claim_here(id)? {
            return Ok(false);
        }
        for target in claims.about(id)? {
            if !self.gone(target.as_ref())? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether something a claim's about has gone from here: a block or
    /// claim this node doesn't hold, or an anchor, that nothing here
    /// references or holds for the public.
    fn gone(&self, key: Key<'_>) -> Result<bool> {
        if self.claims.as_ref().map(|claims| claims.row_of(key)).transpose()?.flatten().is_some() {
            return Ok(false);
        }
        // An identity's always had, being its CID: an anchor's is had
        // while it's referenced
        if key.code() != IDENTITY && self.has(key)? {
            return Ok(false);
        }
        Ok(!self.referenced(key)? && !self.leased(key)?)
    }

    /// Whether a block's a claim this node holds, dissolved or not.
    pub fn is_claim(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.claims.as_ref().map(|claims| claims.row_of(key)).transpose()?.flatten().is_some())
    }

    /// Up to `k` claims here, all if None, for collection to judge, as it
    /// does a sample of blocks: dissolved ones are in no volume to sample.
    pub fn claim_sample(&self, k: Option<usize>) -> Result<Vec<Multihash>> {
        self.claims.as_ref().map_or_else(|| Ok(Vec::new()), |claims| claims.sample_keys(k))
    }

    /// Whether anything here references a block: structure linking to it,
    /// a keep that counts, or an anchor standing (one not tombed) being it
    /// or having been, till that's forgotten. Tags don't keep what they tag, and a tomb's
    /// link to what it retracts is the opposite of a reference.
    pub fn referenced(&self, key: Key<'_>) -> Result<bool> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(false);
        };
        let conn = self.db.conn();
        let mut sources = vec!["SELECT 1 FROM refs WHERE target = ?1".to_owned()];
        for table in ["unixfs_links", "ipld_links"] {
            if conn.prepare_cached("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?.exists([table])? {
                sources.push(format!("SELECT 1 FROM {table} WHERE target = ?1"));
            }
        }
        if self.claims.is_some() {
            sources.push(format!(
                "SELECT 1 FROM claim_targets t JOIN claims c ON c.id = t.claim WHERE t.target = ?1 AND c.kind = 'keep' AND {}",
                claims::LIVE_ANY,
            ));
            // What an anchor is and was, and the anchor itself, while any
            // set of it stands: an anchor is held till it's tombed (`hk
            // anchor rm`), not by being kept or linked. Forgotten versions
            // (`Self::forget_versions`) are tombed sets, so go
            sources.push("SELECT 1 FROM anchor_history_any WHERE value = ?1".to_owned());
            sources.push("SELECT 1 FROM anchor_history_any WHERE anchor = ?1".to_owned());
        }
        // What an overlay names by a mark, till it's committed: one from
        // another anchor is held by nothing else meanwhile. A CID ends in
        // its multihash
        sources.push("SELECT 1 FROM overlay_marks WHERE length(cid) >= length(?2) AND substr(cid, length(cid) - length(?2) + 1) = ?2".to_owned());
        let query = sources.iter().map(|source| format!("EXISTS ({source})")).collect::<Vec<_>>().join(" OR ");
        Ok(conn.prepare_cached(&format!("SELECT {query}"))?.query_row(params![id, key.to_bytes()], |row| row.get(0))?)
    }

    /// Let go of these blocks' copies in the repo's own volumes, structure
    /// too, as garbage collection does: whichever can be. Returns what went,
    /// with what the blocks that went linked to.
    pub fn collect_all(&self, keys: &[Multihash]) -> Result<(Dropping, Vec<Multihash>)> {
        let mut children = std::collections::BTreeMap::new();
        for key in keys {
            if self.collectable(key.as_ref())?.is_none() {
                continue;
            }
            let Some(block) = self.readable(key.as_ref())? else {
                continue;
            };
            // The claims about it have one thing fewer left to be about
            for claim in self.claims.as_ref().map(|claims| claims.about_this(key.as_ref())).transpose()?.unwrap_or_default() {
                children.insert(claim.to_bytes(), claim);
            }
            // A linked anchor's child is what the anchor is now, linked by an
            // IPLD link or a mount point, and so are the claims about it,
            // its sets among them
            let links = crate::links::links(block.cid().codec(), block.data()).unwrap_or_default();
            let followed = followed(block.cid().codec(), block.data());
            for link in links.iter().chain(&followed) {
                let child = owned(link.multihash())?;
                children.insert(child.to_bytes(), child);
                if crate::claim::is_anchor(link) {
                    if let Some(value) = self.anchor_value(link)? {
                        let child = owned(value.multihash())?;
                        children.insert(child.to_bytes(), child);
                    }
                    for claim in self.claims.as_ref().map(|claims| claims.about_this(link.multihash())).transpose()?.unwrap_or_default() {
                        children.insert(claim.to_bytes(), claim);
                    }
                }
            }
        }
        let dropping = self.let_go(keys, Self::collectable)?;
        // What's gone from here is no one's
        let mut forget = self.db.conn().prepare_cached(
            "DELETE FROM holdings WHERE block = (SELECT id FROM multihashes WHERE multihash = ?1)
                 AND block NOT IN (SELECT block FROM blocks)",
        )?;
        for key in keys {
            forget.execute([key.to_bytes()])?;
        }
        Ok((dropping, children.into_values().collect()))
    }

    /// Let go of the copies in the repo's own volumes of whichever of these
    /// blocks `pick` says where to let go of. See `drop_all`.
    fn let_go(&self, keys: &[Multihash], pick: impl Fn(&Self, Key<'_>) -> Result<Option<Vec<Placement>>>) -> Result<Dropping> {
        let mut going: std::collections::BTreeMap<Vec<u8>, (&Multihash, Vec<Placement>)> = std::collections::BTreeMap::new();
        for key in keys {
            if let Some(placed) = pick(self, key.as_ref())? {
                going.insert(key.to_bytes(), (key, placed));
            }
        }
        let holes = self.db.conn().is_autocommit() && self.shards.as_ref().is_some_and(|shards| shards.makes_holes());
        let mut parts: Vec<(Multihash, Multihash)> = Vec::new();
        // On the disk before any hole's made: were it forgotten, ranges
        // would be said to be where there's nothing
        let dropping = self.db.durably(|| {
            let mut freed = 0u64;
            let mut kept: std::collections::BTreeMap<Vec<u8>, Multihash> = std::collections::BTreeMap::new();
            for &(key, ref placed) in going.values() {
                let id = self.db.lookup(key.as_ref())?.ok_or_else(|| Error::Volume(format!("{key:?} isn't here")))?;
                for placement in placed {
                    if placement.1 == "offset" {
                        for blob in self.offsets.as_ref().map(|offsets| offsets.kept_blobs(key.as_ref())).transpose()?.unwrap_or_default() {
                            kept.insert(blob.to_bytes(), blob);
                        }
                        continue;
                    }
                    let Some(bytes) = self.named(placement)?.remove(key.as_ref())? else {
                        return Err(Error::Volume(format!("{} can't let {key:?} go", placement.1)));
                    };
                    self.gave(placement.0, bytes);
                    freed = freed.saturating_add(bytes);
                    self.unrecord(id, placement.0)?;
                }
                // A dissolved claim's in no volume: it's its rows
                if placed.is_empty()
                    && let Some(claims) = &self.claims
                {
                    freed = freed.saturating_add(claims.remove(key.as_ref())?.unwrap_or_default());
                }
            }
            if let Some(offsets) = &self.offsets {
                for blob in kept.values() {
                    let (goes, stays): (Vec<_>, Vec<_>) = offsets.ranges_of(blob.as_ref())?.into_iter().partition(|(block, elsewhere)| *elsewhere || going.contains_key(&block.to_bytes()));
                    if holes && !stays.is_empty() {
                        let goes: Vec<Multihash> = goes.into_iter().map(|(block, _)| block).collect();
                        let (part, gone) = offsets.keep_part(blob.as_ref(), &goes)?;
                        freed = freed.saturating_add(gone);
                        parts.push((blob.clone(), part));
                        continue;
                    }
                    let mut moved = 0u64;
                    for (block, _) in stays {
                        moved = moved.saturating_add(self.move_out(block.as_ref(), Provenance::Unknown)?);
                    }
                    freed = freed.saturating_add(offsets.unkeep(blob.as_ref())?.saturating_sub(moved));
                }
                for &(key, ref placed) in going.values() {
                    if let Some((volume, _)) = placed.iter().find(|(_, form)| form == "offset")
                        && !offsets.ranged(key.as_ref())?
                        && let Some(id) = self.db.lookup(key.as_ref())?
                    {
                        self.unrecord(id, *volume)?;
                    }
                }
            }
            Ok(Dropping { dropped: going.values().map(|&(key, _)| key.clone()).collect(), freed })
        })?;
        // Only now it's sure: what's let go of is let go of whether or not
        // its space can be had
        for (blob, part) in parts {
            if let Some(offsets) = &self.offsets
                && let Err(e) = offsets.make_holes(blob.as_ref(), part.as_ref())
            {
                eprintln!("the space of what was let go of from a kept file isn't freed: {e}");
            }
        }
        Ok(dropping)
    }

    /// Files imported in place, a random sample of them or all.
    pub fn external_files(&self, sample: Option<usize>) -> Result<Vec<ExternalFile>> {
        self.offsets.as_ref().map_or_else(|| Ok(Vec::new()), |offsets| offsets.external_files(sample))
    }

    /// The files imported in place from a path, one for each version
    /// recorded.
    pub fn external_at(&self, path: &Path) -> Result<Vec<ExternalFile>> {
        self.offsets.as_ref().map_or_else(|| Ok(Vec::new()), |offsets| offsets.external_at(path))
    }

    /// Forget whichever of these files imported in place have gone or
    /// changed since, returning the blocks that leaves no longer here.
    pub fn forget_changed(&self, files: &[ExternalFile]) -> Result<Vec<Multihash>> {
        let Some(offsets) = &self.offsets else {
            return Ok(Vec::new());
        };
        self.db.reading_first(|| {
            let mut lost = Vec::new();
            for file in files.iter().filter(|file| file.changed()) {
                for key in offsets.forget_external(file)? {
                    let Some(id) = self.db.lookup(key.as_ref())? else {
                        continue;
                    };
                    for (volume, _) in self.placements(key.as_ref())?.into_iter().filter(|(_, form)| form == "offset") {
                        self.unrecord(id, volume)?;
                    }
                    if !self.has(key.as_ref())? {
                        lost.push(key);
                    }
                }
            }
            Ok(lost)
        })
    }

    /// Forget what's recorded as ranges of kept files that are gone (see
    /// `OffsetStore::forget_gone_kept`), returning what's no longer here,
    /// to be fetched from whoever has it.
    pub fn forget_gone_kept(&self) -> Result<Vec<Multihash>> {
        let Some(offsets) = &self.offsets else {
            return Ok(Vec::new());
        };
        self.db.atomically(|| {
            let mut lost = Vec::new();
            for key in offsets.forget_gone_kept()? {
                let Some(id) = self.db.lookup(key.as_ref())? else {
                    continue;
                };
                for (volume, _) in self.placements(key.as_ref())?.into_iter().filter(|(_, form)| form == "offset") {
                    self.unrecord(id, volume)?;
                }
                if !self.has(key.as_ref())? {
                    lost.push(key);
                }
            }
            Ok(lost)
        })
    }

    /// Before files at or under `path` imported in place are changed,
    /// moved or removed, keep what they were imported as, as blocks of
    /// their own, so the DAGs they're of stay whole, and forget them as
    /// imported in place. An overlay mount's work files are imported in
    /// place as it's committed, and written to again after.
    ///
    /// A file `leaving` its path, removed or replaced, isn't copied: it's
    /// moved into the shards as it is, to be kept whole, where it can be.
    /// One that's to be changed where it is, and one that can't be moved,
    /// is copied out, block by block. Nothing is either if it's whole
    /// somewhere else already. Returns how many blocks were copied.
    pub fn preserve_in_place(&self, path: &Path, leaving: bool) -> Result<usize> {
        let Some(offsets) = &self.offsets else {
            return Ok(0);
        };
        let files = offsets.external_under(path)?;
        if files.is_empty() {
            return Ok(0);
        }
        self.db.atomically(|| {
            // What's changed already is gone, and goes first, so what's
            // left elsewhere is somewhere it can be read
            let (gone, here): (Vec<&ExternalFile>, Vec<&ExternalFile>) = files.iter().partition(|file| file.changed());
            let mut moved = 0usize;
            for file in gone.into_iter().chain(here.iter().copied()) {
                let copy = !file.changed() && !offsets.whole_elsewhere(file.blob.as_ref(), path)?;
                if copy && !(leaving && self.keep_whole(file)?) {
                    for (block, elsewhere) in offsets.ranges_of(file.blob.as_ref())? {
                        if !elsewhere && self.placements(block.as_ref())?.iter().any(|(_, form)| form == "offset") {
                            self.move_out(block.as_ref(), Provenance::Superseded)?;
                            moved = moved.saturating_add(1);
                        }
                    }
                }
                for key in offsets.forget_external(file)? {
                    let Some(id) = self.db.lookup(key.as_ref())? else {
                        continue;
                    };
                    for (volume, _) in self.placements(key.as_ref())?.into_iter().filter(|(_, form)| form == "offset") {
                        self.unrecord(id, volume)?;
                    }
                }
            }
            Ok(moved)
        })
    }

    /// Keep a file imported in place whole, by moving it into the shards,
    /// if it's one worth keeping whole, as an import would have, and its
    /// UnixFS root is known: whether it was.
    fn keep_whole(&self, file: &ExternalFile) -> Result<bool> {
        let (Some(shards), Some(offsets)) = (&self.shards, &self.offsets) else {
            return Ok(false);
        };
        let Ok(meta) = std::fs::symlink_metadata(&file.path) else {
            return Ok(false);
        };
        let threshold = shards.threshold.map_or(0, |threshold| u64::try_from(threshold).unwrap_or(u64::MAX));
        if meta.len() <= threshold || offsets.ranges_of(file.blob.as_ref())?.len() < 2 {
            return Ok(false);
        }
        let Some(root) = offsets.file_root(file.blob.as_ref(), meta.len())? else {
            return Ok(false);
        };
        if !shards.adopt(&file.path, file.blob.as_ref())? {
            return Ok(false);
        }
        shards.record_root(file.blob.as_ref(), root.as_ref())?;
        self.say_kept_root(file.blob.as_ref(), &Self::kept_root(file.blob.as_ref(), root.as_ref())?)?;
        Ok(true)
    }

    /// Files imported in place at or under `from` were moved to `to`:
    /// they're still what they were, where they are now.
    pub fn moved_in_place(&self, from: &Path, to: &Path) -> Result<usize> {
        self.offsets.as_ref().map_or(Ok(0), |offsets| self.db.atomically(|| offsets.moved_external(from, to)))
    }

    /// Move a block out of the kept file it's a range of, to be a block of
    /// its own, placed as its provenance says, returning its size.
    fn move_out(&self, key: Key<'_>, provenance: Provenance<'_>) -> Result<u64> {
        let (Some(block), Some(id)) = (self.readable(key)?, self.db.lookup(key)?) else {
            return Err(Error::Volume(format!("{key:?} can't be read out of its kept file")));
        };
        for (volume, _) in self.placements(key)?.into_iter().filter(|(_, form)| form == "offset") {
            let &volume = self.ids.get(volume).ok_or_else(|| Error::UnknownStore("offset".into()))?;
            self.db.conn().prepare_cached("DELETE FROM blocks WHERE block = ?1 AND volume = ?2")?.execute([id, volume])?;
        }
        let placed = self.place(&block, provenance)?;
        self.record(id, &placed)?;
        Ok(crate::dag::len64(block.data()))
    }

    /// Keep `older` as a delta on `newer`, if both are kept in one volume's
    /// delta store and the delta's shorter: a version of part of a file on
    /// the version written over it, so the newest is whole. Returns
    /// whether it made it one; one already a delta is left as it is.
    pub fn revise(&self, older: &Link, newer: &Link) -> Result<bool> {
        if older.multihash() == newer.multihash() {
            return Ok(false);
        }
        let in_deltas = |cid: &Link| -> Result<Vec<usize>> {
            Ok(self.placements(cid.multihash())?.into_iter().filter(|(_, form)| form == "delta").map(|(volume, _)| volume).collect())
        };
        let newer_in = in_deltas(newer)?;
        let Some(volume) = in_deltas(older)?.into_iter().find(|volume| newer_in.contains(volume)) else {
            return Ok(false);
        };
        let store = self.named(&(volume, "delta".to_owned()))?;
        if store.is_delta(older.multihash())? {
            return Ok(false);
        }
        let (Some(old), Some(new)) = (self.get_block(older)?, self.get_block(newer)?) else {
            return Ok(false);
        };
        let delta = crate::delta::encode(new.data(), old.data()).map_err(|e| Error::Volume(e.to_string()))?;
        self.db.atomically(|| {
            store.put_from(&old, Provenance::Delta { base: newer.multihash(), delta: &delta })?;
            store.is_delta(older.multihash())
        })
    }

    /// Whether a block is here: as `has`, but a dissolved claim's identity
    /// is here only if the claim is.
    pub fn holds(&self, cid: &Link) -> Result<bool> {
        if cid.hashcode() != IDENTITY {
            return self.has(cid.multihash());
        }
        match (crate::claim::dissolved(cid), &self.claims) {
            (Some(claim), Some(claims)) => claims.has_dissolved(&claim),
            (Some(_), None) => Ok(false),
            (None, _) => Ok(true),
        }
    }

    /// A CID for a block by its multihash: the first it was put with, or a
    /// dissolved claim's.
    pub fn cid_of(&self, key: Key<'_>) -> Result<Option<Link>> {
        if key.code() == IDENTITY {
            return Ok(crate::claim::dissolved_cid(key.digest_ref()));
        }
        Ok(self.cids(key)?.into_iter().next())
    }

    /// The copies of a block the catalog knows of, on its volumes attached
    /// or not.
    pub fn replicas(&self, key: Key<'_>) -> Result<Vec<Replica>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(Vec::new());
        };
        let volumes: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached("SELECT v.id, v.label FROM blocks b JOIN volumes v ON v.id = b.volume WHERE b.block = ?1 ORDER BY v.id")?
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        volumes.into_iter().map(|(volume, label)| Ok(Replica { label, risks: self.risks(volume)? })).collect()
    }

    /// A block as it can be read now, verified, under the first CID it was
    /// put with; or None if no copy can be read.
    pub fn read_block(&self, key: Key<'_>) -> Result<Option<Block>> {
        self.readable(key)
    }

    /// Copy blocks to a volume, wherever it is: those under the roots, or
    /// every block if there are none. Claims about what's copied go too,
    /// and tombs retracting them, so tags go where what they tag does.
    /// Returns how many were copied, and the blocks which couldn't be read
    /// to be.
    pub fn copy_to(&self, name: &str, roots: &[Link]) -> Result<CopyReport> {
        let v = self.volumes.iter().position(|volume| volume.name == name)
            .ok_or_else(|| Error::Volume(format!("no volume called {name:?} is attached")))?;
        let mut report = CopyReport::default();
        // Put a batch at a time, for a store that writes several at once
        let mut batch: Vec<(Id, Block)> = Vec::new();
        let mut copy = |key: Option<Multihash>| -> Result<Option<Block>> {
            let Some(key) = key else {
                report.copied = report.copied.saturating_add(self.copy_many(v, &std::mem::take(&mut batch))?);
                return Ok(None);
            };
            let Some(id) = self.db.lookup(key.as_ref())? else {
                report.unreadable.push(key);
                return Ok(None);
            };
            let Some(block) = self.readable(key.as_ref())? else {
                report.unreadable.push(key);
                return Ok(None);
            };
            if !self.placements(key.as_ref())?.iter().any(|&(held, _)| held == v) {
                batch.push((id, block.clone()));
                if batch.len() >= COPY_BATCH {
                    report.copied = report.copied.saturating_add(self.copy_many(v, &std::mem::take(&mut batch))?);
                }
            }
            Ok(Some(block))
        };
        if roots.is_empty() {
            for key in self.keys()? {
                copy(Some(key))?;
            }
            copy(None)?;
            let dissolved = self.claims.as_ref().map_or_else(|| Ok(Vec::new()), |claims| claims.dissolved())?;
            report.claims = self.copy_dissolved(v, &dissolved)?;
            return Ok(report);
        }
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<Link> = roots.to_vec();
        let mut claims = Vec::new();
        while let Some(cid) = stack.pop() {
            if cid.hashcode() == IDENTITY || !seen.insert(cid.multihash().to_bytes()) {
                continue;
            }
            let key = owned(cid.multihash())?;
            claims.extend(self.claims_about(key.as_ref())?);
            if let Some(block) = copy(Some(key))? {
                stack.extend(crate::links::links(cid.codec(), block.data()).unwrap_or_default());
            }
        }
        let (precipitated, dissolved) = self.claims_following(&mut seen, claims, true)?;
        for key in precipitated {
            copy(Some(key))?;
        }
        copy(None)?;
        report.claims = self.copy_dissolved(v, &dissolved)?;
        Ok(report)
    }

    /// These claims and what's about them, however deep, as (precipitated,
    /// dissolved), but those in `seen`, which they're added to. A claim's own
    /// links are what it's about, not part of a DAG, so only what's about it
    /// follows it: its signatures and its tombs. A dissolved claim that's
    /// tombed is gone, leaving its tomb, which says what it was, so that goes
    /// with what it was about. If `keys`, what signed them goes along too,
    /// with its certificates, for them to count elsewhere; not the signs
    /// before each, which would draw in all a device has ever said.
    fn claims_following(&self, seen: &mut std::collections::HashSet<Vec<u8>>, mut pending: Vec<Multihash>, keys: bool) -> Result<(Vec<Multihash>, Vec<Claim>)> {
        let (mut precipitated, mut dissolved) = (Vec::new(), Vec::new());
        let Some(claims) = &self.claims else {
            return Ok((precipitated, dissolved));
        };
        for key in &*seen {
            pending.extend(claims.tombs_once_about(key)?);
        }
        while let Some(key) = pending.pop() {
            let bytes = key.to_bytes();
            if seen.contains(&bytes) {
                continue;
            }
            pending.extend(self.claims_about(key.as_ref())?);
            pending.extend(claims.tombs_once_about(&bytes)?);
            seen.insert(bytes);
            if key.code() == IDENTITY {
                let claim = crate::claim::dissolved_cid(key.digest_ref()).as_ref().and_then(crate::claim::dissolved);
                dissolved.extend(claim);
                continue;
            }
            // Asked of its row: a sign may sign hundreds of thousands of
            // claims, all read to make it whole
            if keys {
                pending.extend(claims.signer(key.as_ref())?);
            }
            precipitated.push(key);
        }
        Ok((precipitated, dissolved))
    }

    /// The claim a multihash names, dissolved or here.
    fn claim_at(&self, key: Key<'_>) -> Result<Option<Claim>> {
        if key.code() == IDENTITY {
            return Ok(crate::claim::dissolved_cid(key.digest_ref()).as_ref().and_then(crate::claim::dissolved));
        }
        Ok(self.claims.as_ref().map_or(Ok(None), |claims| claims.get(key))?.and_then(|data| Claim::parse(&data)))
    }

    /// The claims about these blocks that this account can see, however deep,
    /// and what makes them count elsewhere, as (CID, bytes) by CID, for a
    /// reader with none of this. A block's claims are those targeting it, so
    /// not a set saying it's what some anchor was: that's the anchor's.
    pub fn claims_on(&self, blocks: &[Multihash]) -> Result<Vec<(Link, Vec<u8>)>> {
        let mut pending = Vec::new();
        for block in blocks {
            for key in self.claims_about(block.as_ref())? {
                if self.claim_at(key.as_ref())?.is_some_and(|claim| claim.target().iter().any(|target| target.multihash().to_bytes() == block.to_bytes())) {
                    pending.push(key);
                }
            }
        }
        let mut seen = blocks.iter().map(Multihash::to_bytes).collect();
        let (precipitated, dissolved) = self.claims_following(&mut seen, pending, true)?;
        let mut claims = Vec::new();
        for claim in dissolved {
            if self.visible(claim.cid().multihash())? {
                let block = claim.block();
                claims.push((claim.cid(), block.data().to_vec()));
            }
        }
        for key in precipitated {
            if self.visible(key.as_ref())?
                && let Some(claim) = self.claim_at(key.as_ref())?
            {
                claims.push((claim.cid(), claim.block().data().to_vec()));
            }
        }
        claims.sort_by_key(|(cid, _)| cid.to_bytes());
        Ok(claims)
    }

    /// Put blocks in the first of a volume's stores which takes each, all
    /// those a store's to take at once. Returns how many were taken.
    /// Should one fail, those taken are recorded, and its error returned.
    fn copy_many(&self, v: usize, blocks: &[(Id, Block)]) -> Result<usize> {
        let Some(volume) = self.volumes.get(v) else {
            return Ok(0);
        };
        let (mut left, mut taken, mut failed) = (blocks.iter().collect::<Vec<_>>(), 0_usize, None);
        for store in volume.stores() {
            if left.is_empty() {
                break;
            }
            let puts = store.put_many(&left.iter().map(|(_, block)| block).collect::<Vec<_>>());
            let mut declined = Vec::new();
            for (&pair, put) in left.iter().zip(puts) {
                match put {
                    Ok(Put::Stored) => {
                        self.record(pair.0, &(v, store.name().to_owned()))?;
                        taken = taken.saturating_add(1);
                    },
                    Ok(Put::Declined) => declined.push(pair),
                    Err(e) => failed = failed.or(Some(e)),
                }
            }
            left = declined;
        }
        failed.map_or(Ok(taken), Err)
    }

    /// Put a block in the first of a volume's stores which takes it, and
    /// record it there. Returns whether one did.
    #[cfg(test)]
    fn copy_into(&self, v: usize, id: Id, block: &Block) -> Result<bool> {
        let Some(store) = self.put_into(v, block)? else {
            return Ok(false);
        };
        self.record(id, &(v, store))?;
        Ok(true)
    }

    /// Put a block in the first of a volume's stores which takes it,
    /// recording nothing. Returns that store's name.
    fn put_into(&self, v: usize, block: &Block) -> Result<Option<String>> {
        let Some(volume) = self.volumes.get(v) else {
            return Ok(None);
        };
        for store in volume.stores() {
            if store.put(block)? == Put::Stored {
                return Ok(Some(store.name().to_owned()));
            }
        }
        Ok(None)
    }

    /// A block as it can be read now, under the first CID it was put with,
    /// verified; or None if no copy can be read.
    fn readable(&self, key: Key<'_>) -> Result<Option<Block>> {
        let Ok(Some(data)) = self.get(key) else {
            return Ok(None);
        };
        let cid = match self.cids(key)?.into_iter().next() {
            Some(cid) => cid.into(),
            None => Cidv1::new(crate::cid::RAW_CODEC, decode_key("router", &key.to_bytes())?),
        };
        Ok(Block::verify(cid, data.into_boxed_slice()).ok())
    }

    /// Run `f` in one transaction, for speed and so that a failed import
    /// leaves nothing behind. Other databases written to get one each,
    /// committed first: if the catalog's then fails, what they gained is
    /// caught up with.
    pub fn batch<T, E: From<Error>>(&mut self, f: impl FnOnce(&mut Self) -> std::result::Result<T, E>) -> std::result::Result<T, E> {
        let mut dbs: Vec<Db> = (0..self.volumes.len()).filter_map(|v| self.foreign_db(v).cloned()).collect();
        dbs.push(self.db.clone());
        for db in &dbs {
            db.begin()?;
        }
        // A breath's due a while after the lock's had, not after it was
        // asked for: waited for long, the first would come at once, before
        // a block's keep, so it's weighed by the mesh's copies alone
        if let Some((every, _)) = self.breathing.get() {
            self.breathing.set(Some((every, std::time::Instant::now())));
        }
        self.batching = self.batching.saturating_add(1);
        let mut result = f(self);
        self.batching = self.batching.saturating_sub(1);
        if self.batching == 0 {
            let signed = if result.is_ok() { self.sign_batch() } else { self.unsigned.take().clear(); Ok(()) };
            if let (Ok(_), Err(e)) = (&result, signed) {
                result = Err(e.into());
            }
        }
        let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        for db in &dbs {
            // None, if it failed for want of the lock after a breath
            if !db.conn().is_autocommit() {
                db.conn().execute_batch(end).map_err(Error::from)?;
            }
        }
        result
    }

    /// A batch for a big import, which lets others write as it goes: what
    /// it's done so far is committed every so often, wherever it says it
    /// can [`Self::breathe`]. So it may leave some behind if it fails, which
    /// is only blocks nothing refers to, there for it to skip when tried
    /// again, and collected if it isn't.
    pub fn batch_breathing<T, E: From<Error>>(&mut self, f: impl FnOnce(&mut Self) -> std::result::Result<T, E>) -> std::result::Result<T, E> {
        self.batch_breathing_every(BREATHE_EVERY, f)
    }

    fn batch_breathing_every<T, E: From<Error>>(&mut self, every: std::time::Duration, f: impl FnOnce(&mut Self) -> std::result::Result<T, E>) -> std::result::Result<T, E> {
        self.breathing.set(Some((every, std::time::Instant::now())));
        let result = self.batch(f);
        self.breathing.set(None);
        result
    }

    /// Let others write, if this is a batch that breathes and it's time.
    /// Only where nothing's half done but what a file's ranges wait on, for
    /// which it goes on holding its breath: a range's block is placed before
    /// its range is known, so its file must be settled first. So a big file
    /// holds the lock for as long as it takes to read.
    pub fn breathe(&self) -> Result<()> {
        let Some((every, last)) = self.breathing.get() else {
            return Ok(());
        };
        if self.batching != 1 || last.elapsed() < every || self.offsets.as_ref().is_some_and(|offsets| offsets.is_pending().unwrap_or(true)) {
            return Ok(());
        }
        self.sign_batch()?;
        let mut dbs: Vec<Db> = (0..self.volumes.len()).filter_map(|v| self.foreign_db(v).cloned()).collect();
        dbs.push(self.db.clone());
        for db in &dbs {
            db.conn().execute_batch("COMMIT")?;
        }
        std::thread::sleep(BREATH);
        self.wait_for_writers(BREATHING_WAIT)?;
        for db in &dbs {
            db.begin()?;
        }
        self.breathing.set(Some((every, std::time::Instant::now())));
        Ok(())
    }

    /// The claim store, if there is one.
    pub fn claims(&self) -> Option<&ClaimStore> {
        self.claims.as_deref()
    }

    /// Tag a block, with a claim of its own so it can be retracted alone.
    /// Returns the claim's CID.
    pub fn tag(&self, target: &Link, tag: &Link) -> Result<Link> {
        let group = Group::new([target.clone()], tag.clone()).ok_or(Error::NoClaims)?;
        // A tomb is forever, so tagging again once untagged takes the next
        // time that hasn't been, as a keep does
        let mut n = 0u64;
        let claim = loop {
            let claim = Claim::Group(group.clone().again(n));
            if !self.claims.as_ref().map(|claims| claims.retracted(&claim.cid())).transpose()?.unwrap_or_default() {
                break claim;
            }
            n = n.saturating_add(1);
        };
        self.put_claim(&claim)
    }

    /// Keep a block, and what it links to, with a claim of its own so it
    /// can be let go of alone. Returns the claim's CID.
    pub fn keep(&self, target: &Link) -> Result<Link> {
        self.keep_as(target, None)
    }

    /// Keep a block and what it links to, asking for `copies` failures to
    /// lose what this is the nearest keep of, rather than what the mesh
    /// runs with. Returns the keep's CID.
    pub fn keep_copies(&self, target: &Link, copies: usize) -> Result<Link> {
        self.keep_as(target, Some(u64::try_from(copies).unwrap_or(u64::MAX)))
    }

    /// Keep a block and what it links to, asking for `copies` failures to
    /// lose what this is the nearest keep of, if it says. Returns the
    /// keep's CID.
    pub fn keep_as(&self, target: &Link, copies: Option<u64>) -> Result<Link> {
        self.keep_on(target, copies, &[])
    }

    /// Keep a block and what it links to, as `keep_as` does, pinned on
    /// these devices, by key: each holds a copy, within its capacity.
    /// Returns the keep's CID.
    pub fn keep_on(&self, target: &Link, copies: Option<u64>, on: &[Link]) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let keep = crate::claim::Keep::new([target.clone()]).ok_or(Error::NoClaims)?.with_copies(copies).on(on.iter().cloned());
        // A tomb is forever, so keeping again once a keep's been tombed takes
        // the next time that hasn't been
        let mut n = 0u64;
        let claim = loop {
            let claim = Claim::Keep(keep.clone().again(n));
            if !claims.retracted(&claim.cid())? {
                break claim;
            }
            n = n.saturating_add(1);
        };
        self.put_claim(&claim)
    }

    /// Whether a holder that counts for anyone holds a block: it's in the
    /// reach of a keep's target that a keep counting targets, or of an
    /// anchor with a set that counts, as an anchor is held till it's
    /// tombed and holds what it is and was. Without claims to keep,
    /// everything is kept.
    pub fn kept_under(&self, key: Key<'_>) -> Result<bool> {
        self.kept_under_by(key, claims::LIVE_ANY)
    }

    /// Whether a holder that counts for the acting account's user holds a
    /// block: whether its mesh keeps it, as far as this node can say.
    pub fn kept_for_acting(&self, key: Key<'_>) -> Result<bool> {
        self.kept_under_by(key, claims::LIVE)
    }

    /// Whether a block's pinned on a device, by its key, by a pin it
    /// holds: in the reach of what a keep that counts pins there, or of a
    /// holder that reaches, and so on up, anchors and all. Nothing's
    /// walked while no keep's pinned anywhere.
    pub fn pinned_on(&self, key: Key<'_>, device: &Link) -> Result<bool> {
        if self.claims.is_none() || !self.db.conn().prepare_cached("SELECT 1 FROM keep_on LIMIT 1")?.exists([])? {
            return Ok(false);
        }
        let live = claims::LIVE;
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "WITH RECURSIVE up (h) AS (
                     SELECT r.holder FROM multihashes m JOIN kept_reach r ON r.block = m.id WHERE m.multihash = ?1
                     UNION SELECT e.holder FROM kept_edges e JOIN up ON e.child = up.h
                 )
                 SELECT 1 FROM up JOIN claim_targets t ON t.target = up.h JOIN claims c ON c.id = t.claim JOIN keep_on o ON o.claim = c.id
                 WHERE o.device = (SELECT id FROM multihashes WHERE multihash = ?2) AND c.kind = 'keep'
                     AND c.id NOT IN (SELECT claim FROM pin_refused) AND {live}"
            ))?
            .exists(params![key.to_bytes(), device.multihash().to_bytes()])?)
    }

    /// The devices a block's pinned on, by their keys, whether each holds
    /// the pin or has refused it: so every machine says the same.
    pub fn pinned_devices(&self, key: Key<'_>) -> Result<Vec<Link>> {
        if self.claims.is_none() || !self.db.conn().prepare_cached("SELECT 1 FROM keep_on LIMIT 1")?.exists([])? {
            return Ok(Vec::new());
        }
        let conn = self.db.conn();
        let mut stmt = conn.prepare_cached(&pinned_sql())?;
        claims::links(stmt.query_map([key.to_bytes()], claims::pair)?)
    }

    /// The peers other nodes have said hold a block, by peer ID: what this
    /// node's heard, whether it still believes it or not (see
    /// `net::durability`), and nothing if it's run no node.
    pub fn sighted(&self, key: Key<'_>) -> Result<Vec<String>> {
        let conn = self.db.conn();
        if !conn.prepare_cached("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sightings'")?.exists([])? {
            return Ok(Vec::new());
        }
        let Some(block) = self.db.lookup(key)? else {
            return Ok(Vec::new());
        };
        Ok(conn.prepare_cached("SELECT DISTINCT peer FROM sightings WHERE block = ?1 ORDER BY peer")?.query_map([block], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// What a holder reaches, and the holders it reaches, and so on down,
    /// in bytes: what's here; what isn't, as directories' links to it say
    /// it is, with what's below it; and how many blocks are here, and how
    /// many aren't that no link says the size of.
    pub fn reach_size(&self, holder: &Link) -> Result<ReachSize> {
        let (here, linked, blocks, unknown): (Option<i64>, Option<i64>, i64, i64) = self.db.conn()
            .prepare_cached(&format!(
                "WITH {DOWN}, reached (block, here) AS (
                     SELECT DISTINCT r.block, r.block IN (SELECT block FROM blocks) FROM down JOIN kept_reach r ON r.holder = down.h
                 ),
                 sized (here, size) AS (
                     SELECT here, CASE WHEN here THEN (SELECT max(size) FROM holdings h WHERE h.block = reached.block)
                         ELSE (SELECT max(tsize) FROM unixfs_links l WHERE l.target = reached.block) END
                     FROM reached
                 )
                 SELECT (SELECT sum(size) FROM sized WHERE here), (SELECT sum(size) FROM sized WHERE NOT here),
                     (SELECT count(*) FROM sized WHERE here), (SELECT count(*) FROM sized WHERE NOT here AND size IS NULL)"
            ))?
            .query_row([holder.multihash().to_bytes()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        let count = |n: i64| u64::try_from(n).unwrap_or_default();
        Ok(ReachSize { here: here.map_or(0, count), linked: linked.map_or(0, count), blocks: count(blocks), unknown: count(unknown) })
    }

    /// Of what these holders reach, and the holders they reach, and so on
    /// down, so many at most of the blocks that aren't here, by the CIDs
    /// directories link to them by, or claims name them by. One neither
    /// names isn't found.
    pub fn reach_lacking(&self, holders: &[Link], most: usize) -> Result<Vec<Link>> {
        let mut lacking = Vec::new();
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "WITH {DOWN}
             SELECT prefix, multihash FROM (
                 SELECT coalesce((SELECT prefix FROM unixfs_links l WHERE l.target = x.block LIMIT 1), (SELECT prefix FROM claim_targets t WHERE t.target = x.block LIMIT 1)) AS prefix, m.multihash
                 FROM (SELECT DISTINCT r.block FROM down JOIN kept_reach r ON r.holder = down.h WHERE r.block NOT IN (SELECT block FROM blocks)) x
                 JOIN multihashes m ON m.id = x.block
             ) WHERE prefix IS NOT NULL
             LIMIT ?2"
        ))?;
        for holder in holders {
            let left = most.saturating_sub(lacking.len());
            if left == 0 {
                break;
            }
            let rows: Vec<(Vec<u8>, Vec<u8>)> = stmt.query_map(params![holder.multihash().to_bytes(), i64::try_from(left).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (mut cid, multihash) in rows {
                cid.extend(multihash);
                if let Ok(cid) = Link::decode(&cid) {
                    lacking.push(cid);
                }
            }
        }
        Ok(lacking)
    }

    /// How many failures it should take to lose a block, as trim and
    /// audits weigh it: `copies_wanted`, or `default` where no keep says.
    /// While no keep states a count, that's `default` whatever reaches
    /// the block, so nothing's walked.
    pub fn copies_target(&self, key: Key<'_>, default: usize) -> Result<usize> {
        if self.claims.is_some() && !self.db.conn().prepare_cached("SELECT 1 FROM keep_copies LIMIT 1")?.exists([])? {
            return Ok(default);
        }
        Ok(self.copies_wanted(key, default)?.unwrap_or(default))
    }

    /// How many failures it should take to lose a block, for the acting
    /// account's user: of each holder whose reach it's in, what the
    /// nearest keep says, as its `copies` or else `default`, climbing past
    /// holders no keep counting targets to those that reach them, or
    /// `default` where none do; of them all, the most. None if no holder
    /// counting for the user holds it.
    pub fn copies_wanted(&self, key: Key<'_>, default: usize) -> Result<Option<usize>> {
        if self.claims.is_none() {
            return Ok(Some(default));
        }
        if !self.kept_for_acting(key)? {
            return Ok(None);
        }
        let live = claims::LIVE;
        let owns = |h: &str| format!("EXISTS (SELECT 1 FROM claim_targets ot JOIN claims c ON c.id = ot.claim WHERE ot.target = {h} AND c.kind = 'keep' AND {live})");
        let most: Option<i64> = self.db.conn()
            .prepare_cached(&format!(
                "WITH RECURSIVE up (h) AS (
                     SELECT r.holder FROM multihashes m JOIN kept_reach r ON r.block = m.id WHERE m.multihash = ?1
                     UNION SELECT e.holder FROM kept_edges e JOIN up ON e.child = up.h WHERE NOT {owned}
                 )
                 SELECT max(CASE
                     WHEN {owned} THEN (
                         SELECT max(coalesce(k.copies, ?2)) FROM claim_targets ot JOIN claims c ON c.id = ot.claim
                         LEFT JOIN keep_copies k ON k.claim = c.id WHERE ot.target = up.h AND c.kind = 'keep' AND {live})
                     WHEN NOT EXISTS (SELECT 1 FROM kept_edges e WHERE e.child = up.h) THEN ?2
                 END) FROM up",
                owned = owns("up.h"),
            ))?
            .query_row(params![key.to_bytes(), i64::try_from(default).unwrap_or(i64::MAX)], |row| row.get(0))?;
        Ok(Some(most.map_or(default, |most| usize::try_from(most).unwrap_or(default))))
    }

    /// Whether a holder that counts for users the condition `live` allows
    /// holds a block: one whose reach it's in, or one reaching that, and so
    /// on, through keeps' targets but never into an anchor, which only its
    /// own sets hold.
    fn kept_under_by(&self, key: Key<'_>, live: &str) -> Result<bool> {
        if self.claims.is_none() {
            return Ok(true);
        }
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "WITH RECURSIVE up (h) AS (
                     SELECT r.holder FROM multihashes m JOIN kept_reach r ON r.block = m.id WHERE m.multihash = ?1
                     UNION SELECT e.holder FROM kept_edges e JOIN up ON e.child = up.h WHERE NOT {anchor}
                 )
                 SELECT 1 FROM up WHERE EXISTS (
                     SELECT 1 FROM claim_targets ht JOIN claims c ON c.id = ht.claim
                     WHERE ht.target = up.h AND c.kind IN ('keep', 'set') AND {live}) LIMIT 1",
                anchor = claims::kept::anchor("up.h"),
            ))?
            .exists([key.to_bytes()])?)
    }

    /// Whether a block is in the repo of the account this acts for: it
    /// put it here within the grace period, a keep or anchor that counts
    /// for its user holds it, or it's a claim no other account alone
    /// signed.
    /// Anything else here is another account's, which this one can't
    /// read, serve or hear of. Without claims, everything is anyone's.
    pub fn visible(&self, key: Key<'_>) -> Result<bool> {
        let Some(claims) = &self.claims else {
            return Ok(true);
        };
        if let Some((guest, shared)) = &self.guest {
            if shared.contains(&key.to_bytes()) {
                return Ok(true);
            }
            if key.code() == IDENTITY || claims.has(key)? {
                return Ok(false);
            }
            return self.reached_by_guest(key, guest);
        }
        // An identity block is its CID, so it hides nothing, but a
        // dissolved claim is still someone's to tell
        if key.code() == IDENTITY {
            return Ok(!claims.withheld(key, self.uid)?);
        }
        let held = self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM holdings h JOIN multihashes m ON m.id = h.block
                 WHERE m.multihash = ?1 AND h.uid = ?2 AND h.since >= ?3",
            )?
            .exists(params![key.to_bytes(), self.uid, held_since()])?;
        if held || self.kept_for_acting(key)? || self.shared_with_acting(key)? {
            return Ok(true);
        }
        Ok(claims.has(key)? && !claims.withheld(key, self.uid)?)
    }

    /// Whether a block is what another user's view of an anchor reaches,
    /// that the acting user may read: what it is or was, or what that
    /// links to, however indirectly, through what it mounts.
    fn shared_with_acting(&self, key: Key<'_>) -> Result<bool> {
        let shared = self.db.conn()
            .prepare_cached("SELECT 1 FROM anchor_access WHERE command = 'read' AND user = (SELECT id FROM multihashes WHERE multihash = acting_user()) LIMIT 1")?
            .exists([])?;
        if !shared {
            return Ok(false);
        }
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "WITH RECURSIVE up (id) AS (
                     SELECT id FROM multihashes WHERE multihash = ?1
                     {links}
                     {history}
                 )
                 SELECT 1 FROM up
                 JOIN set_claims s ON s.value = up.id JOIN claims c ON c.id = s.id JOIN claim_targets t ON t.claim = c.id
                 JOIN anchor_access ar ON ar.anchor = t.target AND ar.command = 'read'
                     AND ar.user = (SELECT id FROM multihashes WHERE multihash = acting_user())
                 WHERE {} LIMIT 1",
                claims::in_view("c", "s", "t", "ar.owner"),
                links = up_by_links("1"),
                history = up_by_history("anchor_history", "1"),
            ))?
            .exists([key.to_bytes()])?)
    }

    /// Whether a block's here and is what a set shared with a guest
    /// reaches, as `as_guest` says: a set of a view they may read, or one
    /// made for their own view.
    fn reached_by_guest(&self, key: Key<'_>, guest: &Link) -> Result<bool> {
        if !self.has(key)? {
            return Ok(false);
        }
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "WITH RECURSIVE up (id) AS (
                     SELECT id FROM multihashes WHERE multihash = ?1
                     {links}
                     {history}
                 )
                 SELECT 1 FROM up
                 JOIN set_claims s ON s.value = up.id JOIN claims c ON c.id = s.id JOIN claim_targets t ON t.claim = c.id
                 WHERE {} LIMIT 1",
                claims::shared_with("c", "s", "t", "(SELECT id FROM multihashes WHERE multihash = ?2)"),
                links = up_by_links("1"),
                history = up_by_history("anchor_history", "1"),
            ))?
            .exists(params![key.to_bytes(), guest.multihash().to_bytes()])?)
    }

    /// Whether a block is in any other account's repo: put here by it
    /// within the grace period, or held by a keep or anchor that counts
    /// for another user. Copies the acting account's mesh can spare are only
    /// spare here if it isn't.
    pub fn visible_to_others(&self, key: Key<'_>) -> Result<bool> {
        let others = self.db.conn().prepare_cached("SELECT 1 FROM holdings WHERE uid < ?1 OR uid > ?1 LIMIT 1")?.exists([self.uid])?
            || self.db.conn().prepare_cached("SELECT 1 FROM accounts WHERE uid != ?1 LIMIT 1").and_then(|mut stmt| stmt.exists([self.uid])).unwrap_or(false);
        if self.claims.is_none() || !others {
            return Ok(false);
        }
        let held = self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM holdings h JOIN multihashes m ON m.id = h.block
                 WHERE m.multihash = ?1 AND h.uid != ?2 AND h.since >= ?3",
            )?
            .exists(params![key.to_bytes(), self.uid, held_since()])?;
        Ok(held || self.kept_under_by(key, claims::LIVE_OTHERS)?)
    }

    /// What isn't here of the DAG under a root: each block linked to,
    /// the root included, which isn't held or can't be read (a raw block,
    /// which links nothing, if it isn't placed: it's not read). What's
    /// missing isn't walked into, so it's only the edge of what's here.
    ///
    /// A node only keeps what it holds all of: whatever else is
    /// collecting what a keep links to, the keeper's copy survives, and
    /// is replicated again from there.
    pub fn missing_under(&self, root: &Link) -> Result<Vec<Link>> {
        let mut missing = Vec::new();
        self.walk_under(root, &mut |cid, _, here| {
            if !here {
                missing.push(cid.clone());
            }
            Ok(())
        })?;
        Ok(missing)
    }

    /// Visit each block of the DAG under a root once, the root included,
    /// as `missing_under` walks it: following anchors to what they are now
    /// and keeps to what they target, and not into what isn't here. Each comes with its size, if it's known (a
    /// raw block's, as a link to it says), and whether it's here.
    pub fn walk_under(&self, root: &Link, visit: &mut Visit<'_>) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        let mut queue = vec![root.clone()];
        while let Some(cid) = queue.pop() {
            if !seen.insert(cid.to_bytes()) {
                continue;
            }
            let data = if cid.hashcode() == IDENTITY {
                self.holds(&cid)?.then(|| cid.digest_ref().to_vec())
            }
            // A raw block links nothing, so it's enough that it's placed:
            // reading every leaf would read every byte under the root
            else if cid.codec() == crate::cid::RAW_CODEC {
                visit(&cid, self.linked_size(cid.multihash())?, !self.placements(cid.multihash())?.is_empty())?;
                continue;
            }
            else {
                self.get_block(&cid).ok().flatten().map(|block| block.data().to_vec())
            };
            let Some(data) = data else {
                visit(&cid, None, false)?;
                continue;
            };
            if cid.hashcode() != IDENTITY {
                visit(&cid, u64::try_from(data.len()).ok(), true)?;
            }
            // An anchor is what it is now
            if crate::claim::is_anchor(&cid) {
                queue.extend(self.anchor_value(&cid)?);
                continue;
            }
            if cid.codec() == crate::cid::DAG_CBOR_CODEC
                && let Some(Claim::Keep(keep)) = Claim::parse(&data)
            {
                queue.extend(keep.target().iter().cloned());
                continue;
            }
            queue.extend(crate::links::links(cid.codec(), &data).unwrap_or_default());
        }
        Ok(())
    }

    /// A raw block's size as a UnixFS link to it says, if one does: a
    /// file's link to its chunk says it as its block size, a directory's to
    /// a file of one block as its `Tsize`, all there is under it.
    pub(crate) fn linked_size(&self, key: Key<'_>) -> Result<Option<u64>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(None);
        };
        let size: Option<i64> = self.db.conn().prepare_cached("SELECT max(coalesce(blocksize, tsize)) FROM unixfs_links WHERE target = ?1")?.query_row([id], |row| row.get(0))?;
        Ok(size.and_then(|size| u64::try_from(size).ok()))
    }

    /// The mount at a path, if there's one.
    pub fn mount_at(&self, path: &Path) -> Result<Option<Mount>> {
        Ok(self.mounts()?.into_iter().find(|mount| mount.path == path))
    }

    /// The mounts a path is, or is under.
    pub fn mounts_over(&self, path: &Path) -> Result<Vec<Mount>> {
        Ok(self.mounts()?.into_iter().filter(|mount| path.starts_with(&mount.path)).collect())
    }

    pub fn mounts(&self) -> Result<Vec<Mount>> {
        let mut stmt = self.db.conn().prepare_cached("SELECT anchor, path, chunk_size, width, hidden, overlay FROM mounts ORDER BY path")?;
        let rows = stmt.query_map([], |row| Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, bool>(5)?,
        )))?;
        rows.map(|row| {
            let (anchor, path, chunk_size, width, hidden, overlay) = row?;
            Ok(Mount {
                anchor: Link::decode(&anchor).map_err(|e| Error::Invalid { store: "router", reason: format!("anchor: {e:?}") })?,
                path: self.db.path_at(&path),
                chunk_size: usize::try_from(chunk_size).unwrap_or_default(),
                width: usize::try_from(width).unwrap_or_default(),
                hidden,
                overlay,
            })
        })
        .collect()
    }

    /// What each file of what's watched at `path` was last imported as,
    /// for those unchanged since, so importing it again with the same
    /// settings needn't read them: from what its anchor is now.
    fn imported_before(&self, importer: &crate::import::Importer, path: &Path) -> Result<std::collections::HashMap<PathBuf, crate::dag::DagLink>> {
        let mut before = std::collections::HashMap::new();
        let Some(mount) = self.mount_at(path)?.filter(|mount| !mount.overlay && mount.chunk_size == importer.chunk_size && mount.width == importer.layout.width) else {
            return Ok(before);
        };
        let Some(root) = self.anchor_value(&mount.anchor)? else {
            return Ok(before);
        };
        // Each entry, with the size its directory says it is
        let mut pending: Vec<(PathBuf, Link, Option<u64>)> = vec![(path.to_path_buf(), root, None)];
        while let Some((at, cid, tsize)) = pending.pop() {
            match crate::export::stat(self, &cid) {
                Ok(crate::export::Kind::Directory(_)) => {
                    for entry in crate::export::list(self, &cid).unwrap_or_default() {
                        let name = std::ffi::OsStr::from_bytes(&entry.name);
                        pending.push((at.join(name), entry.cid, entry.size));
                    }
                },
                Ok(crate::export::Kind::File(filesize, _)) => {
                    let (crate::cid::AnyCid::V1(cid), Some(tsize)) = (cid, tsize) else {
                        continue;
                    };
                    let unchanged = self.external_at(&at)?.iter().any(|file| !file.changed());
                    if unchanged {
                        before.insert(at, crate::dag::DagLink { cid, tsize, filesize });
                    }
                },
                _ => {},
            }
        }
        Ok(before)
    }

    /// The directories and files watched: imported in place, and again as
    /// they change, each mounted on an anchor (`hk watch`).
    pub fn watches(&self) -> Result<Vec<Mount>> {
        Ok(self.mounts()?.into_iter().filter(|mount| !mount.overlay).collect())
    }

    /// Stop watching what's at a path, or mounted on an anchor: whatever
    /// state it's in, its anchor stays as it was last imported, kept as it
    /// was, read from the files where they are while they're unchanged.
    /// Returns what was watched, if anything was.
    pub fn unwatch(&self, path: Option<&Path>, anchor: Option<&Link>) -> Result<Option<Mount>> {
        let Some(watch) = self.watches()?.into_iter().find(|watch| Some(watch.path.as_path()) == path || Some(&watch.anchor) == anchor) else {
            return Ok(None);
        };
        self.db.conn().prepare_cached("DELETE FROM mounts WHERE path = ?1 AND NOT overlay")?.execute([self.db.path_to(&watch.path)])?;
        Ok(Some(watch))
    }

    /// The rules a watched directory's import heeds besides its own rules
    /// files: the root's top's rules file, as the mount heeds it, or
    /// what it'll start as while the top's never been committed.
    pub fn watch_rules(&self) -> Result<crate::rules::Rules> {
        let rules = crate::rules::Rules::default();
        // A soup whose top's never been committed has the rules its file
        // will start as
        let Some(top) = self.root_anchor()?.map(|root| self.anchor_value(&root)).transpose()?.flatten() else {
            return Ok(crate::rules::Rules::parse(crate::rules::FIRST).0);
        };
        let Some(file) = crate::export::list(self, &top).ok().and_then(|listed| listed.into_iter().find(|entry| entry.name == crate::rules::FILE.as_bytes())) else {
            return Ok(rules);
        };
        let text = crate::export::read_at(self, &file.cid, 0, crate::rules::MOST).unwrap_or_default();
        let (root, errors) = crate::rules::Rules::parse(&String::from_utf8_lossy(&text));
        for e in errors {
            eprintln!("{} at the root's top: {e}", crate::rules::FILE);
        }
        Ok(rules.then(root))
    }

    /// The directory the repo's in, as it was opened: none for one in
    /// memory.
    pub fn repo_dir(&self) -> Option<&Path> {
        self.db.0.dirs.first().map(PathBuf::as_path)
    }

    /// Record a mount, replacing whatever was at its path.
    pub fn mount(&self, mount: &Mount) -> Result<()> {
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO mounts (anchor, path, chunk_size, width, hidden, overlay) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![
                mount.anchor.to_bytes(),
                self.db.path_to(&mount.path),
                i64::try_from(mount.chunk_size).unwrap_or(i64::MAX),
                i64::try_from(mount.width).unwrap_or(i64::MAX),
                mount.hidden,
                mount.overlay,
            ])?;
        Ok(())
    }

    /// Say what programs worked out of the files imported: which chunker cut
    /// each (`hk.chunker`), and what extractors said (`hk.exif.taken`).
    pub fn say(&self, programs: &crate::import::Programs) -> Result<()> {
        for (root, name, value) in programs.said() {
            self.set_attr(&root, &name, Some(value))?;
        }
        Ok(())
    }

    /// The program a file's root was cut by, as its `hk.chunker` says: none
    /// if it was cut by size.
    pub fn cut_by(&self, root: &Link) -> Result<Option<Link>> {
        let heads = self.attrs_of(root.multihash())?.remove(crate::claim::Attr::CHUNKER).unwrap_or_default();
        Ok(heads.into_iter().find_map(|(_, attr)| match attr.value() {
            Some(crate::claim::Value::Link(program)) => Some(program.clone()),
            _ => None,
        }))
    }

    /// Import a path in place, mounted on its anchor, or a new one: the
    /// anchor's set to what it's imported as, if that's new. Returns the
    /// mount and what it's now.
    pub fn import_mounted(&mut self, importer: &crate::import::Importer, path: &Path, report: &mut dyn FnMut(&Path, &crate::dag::DagLink)) -> Result<(Mount, Link)> {
        let path = std::fs::canonicalize(path)?;
        // What a watched directory's rules leave out isn't imported
        let importer = &crate::import::Importer {
            chunk_size: importer.chunk_size,
            layout: crate::dag::BalancedLayout { width: importer.layout.width },
            hidden: importer.hidden,
            rules: Some(std::sync::Arc::new(self.watch_rules()?)),
            ..crate::import::Importer::default()
        };
        let previous = self.imported_before(importer, &path)?;
        let mut mtimes: Vec<(Link, i64)> = Vec::new();
        let mut note = |p: &Path, link: &crate::dag::DagLink| {
            mtimes.extend(crate::import::mtime(p).map(|mtime| (link.cid.clone().into(), mtime)));
            report(p, link);
        };
        let root = importer
            .add_path(&path, &mut InPlace::new(self).again(previous), &mut note)?
            .ok_or_else(|| Error::Invalid { store: "router", reason: format!("unsupported file type: {}", path.display()) })?;
        let root: Link = root.cid.into();
        self.say(&importer.programs)?;
        // Once for each block: what's only been touched since is as it was
        for (cid, mtime) in mtimes {
            if self.mtime_of(cid.multihash())?.is_none() {
                self.say_mtime(&cid, mtime)?;
            }
        }
        let anchor = match self.mount_at(&path)? {
            Some(mount) => mount.anchor,
            None => self.new_anchor()?,
        };
        let mount = Mount { anchor, path, chunk_size: importer.chunk_size, width: importer.layout.width, hidden: importer.hidden, overlay: false };
        self.mount(&mount)?;
        if self.anchor_value(&mount.anchor)?.as_ref() != Some(&root) {
            self.set_anchor(&mount.anchor, &root)?;
        }
        Ok((mount, root))
    }

    /// Import an overlay mount again as [`Self::remount`] does, setting
    /// its anchor only if `still()` says nothing was written to it while
    /// it was imported. Returns what it's now, or none if something was.
    ///
    /// It breathes as it goes, as a big import does (see
    /// `batch_breathing`), so a lot written at once doesn't keep everyone
    /// else waiting till it's all in: the anchor's only set at the end.
    pub fn remount_if(&mut self, mount: &Mount, still: &dyn Fn() -> bool) -> Result<Option<Link>> {
        self.remount_if_every(BREATHE_EVERY, mount, still)
    }

    /// As `remount_if`, breathing every so often.
    pub(crate) fn remount_if_every(&mut self, every: std::time::Duration, mount: &Mount, still: &dyn Fn() -> bool) -> Result<Option<Link>> {
        self.batch_breathing_every(every, |catalog| catalog.import_overlay_if(mount, still))
    }

    /// Import a mount again, as it's changed. Returns what it's now.
    pub fn remount(&mut self, mount: &Mount) -> Result<Link> {
        if mount.overlay {
            return self.batch_breathing(|catalog| catalog.import_overlay(mount));
        }
        // Not watched any more, it's not watched again
        if self.mount_at(&mount.path)?.is_none_or(|now| now.anchor != mount.anchor) {
            return Err(Error::User(format!("{} isn't watched", mount.path.display())));
        }
        let importer = mount.importer();
        let path = mount.path.clone();
        self.batch(|catalog| catalog.import_mounted(&importer, &path, &mut |_, _| {}).map(|(_, root)| root))
    }

    /// A new anchor, an empty identity to hang claims on.
    pub fn new_anchor(&self) -> Result<Link> {
        Ok(crate::claim::anchor()?)
    }

    /// Say an anchor is `value` now, in place of every head it has,
    /// which merges a fork: returning the set's CID.
    pub fn set_anchor(&self, anchor: &Link, value: &Link) -> Result<Link> {
        let heads = self.claims.as_ref().ok_or(Error::NoClaims)?.heads(anchor.multihash())?;
        self.put_set(anchor, value, &heads.into_iter().map(|(set, _, _)| set).collect::<Vec<_>>())
    }

    /// Say an anchor is `value`, in place of these of its sets alone: a fork
    /// of any others, merged with them.
    pub fn set_anchor_after(&self, anchor: &Link, value: &Link, prev: &[Link]) -> Result<Link> {
        self.put_set(anchor, value, prev)
    }

    /// Say an anchor is `value` too, beside whatever it is, replacing
    /// nothing: a fork, merged with what it is. What a repo named before
    /// joining a mesh joins what the mesh names so.
    pub fn set_anchor_beside(&self, anchor: &Link, value: &Link) -> Result<Link> {
        self.put_set(anchor, value, &[])
    }

    /// Say an anchor is `value`, in place of these of its sets, having
    /// written these paths, though they hold what they did, as when a
    /// conflict's resolved to its latest version.
    ///
    /// `anchor` may be a user's view of one (see `claim::view`): the set's
    /// then of the anchor, for their view, which counts there if the user
    /// this acts for may write it, and is refused if not.
    pub fn set_anchor_wrote(&self, anchor: &Link, value: &Link, prev: &[Link], wrote: &[merge::Path]) -> Result<Link> {
        let latest = self.anchor_history(anchor)?.last().map_or(0, |&(at, _)| at.saturating_add(1));
        let at = now().max(latest);
        let wrote = wrote.iter().map(|path| path.join(&b'/'));
        let (of, owner) = self.written_view(anchor)?;
        let set = crate::claim::Set::new([of], value.clone(), at).ok_or(Error::NoClaims)?.after(Some(prev.to_vec())).wrote(wrote).for_view(owner);
        let set = self.put_claim(&Claim::Set(set))?;
        self.carry(prev, value)?;
        Ok(set)
    }

    /// What a claim saying what an anchor is targets, and whose view it's
    /// for, if it isn't the user's own: the anchor a view's of, if it's a
    /// view this user may write, or the anchor.
    fn written_view(&self, anchor: &Link) -> Result<(Link, Option<Link>)> {
        let Some((of, owner)) = crate::claim::viewed(anchor) else {
            return Ok((anchor.clone(), None));
        };
        if !self.may_write(anchor)? {
            return Err(Error::User(format!("{} hasn't let this user write their {of}", crate::keys::peer_id(&owner))));
        }
        let own = self.claims.as_ref().and_then(|claims| claims.acting()).is_some_and(|acting| acting == owner.multihash().to_bytes());
        Ok((of, (!own).then_some(owner)))
    }

    /// Bind an anchor, or a user's view of one, to a node's service, as of
    /// now: see `claim::Serve`. Returns the claim.
    pub fn serve_anchor(&self, anchor: &Link, node: &[u8], service: &str, persist: bool) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let latest = claims.serves(anchor.multihash())?.first().map_or(0, |(_, serve)| serve.at().saturating_add(1));
        let at = now_ms().max(latest);
        let (of, owner) = self.written_view(anchor)?;
        let serve = crate::claim::Serve::new(of, node.to_vec(), service.to_owned(), persist, at)
            .ok_or_else(|| Error::User("a serve claim needs a node and a service".into()))?
            .for_view(owner);
        self.put_claim(&Claim::Serve(serve))
    }

    /// Who serves an anchor, or a user's view of one, if anyone: the latest
    /// serve claim that counts.
    pub fn serving(&self, anchor: &Link) -> Result<Option<crate::claim::Serve>> {
        self.claims.as_ref().map_or(Ok(None), |claims| claims.serving(anchor.multihash()))
    }

    /// Stop an anchor, or a user's view of one, being served: a tomb of
    /// each serve claim that counts. Returns the tombs.
    pub fn unserve_anchor(&self, anchor: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for (serve, _) in claims.serves(anchor.multihash())? {
            tombs.push(self.put_claim(&Claim::Tomb(Tomb::new([serve]).ok_or(Error::NoClaims)?))?);
        }
        Ok(tombs)
    }

    /// Whether the user this acts for may set an anchor, or a user's view
    /// of one (see `claim::view`): their own view of any, and another's if
    /// they've been given `/anchor/write` on it.
    pub fn may_write(&self, anchor: &Link) -> Result<bool> {
        self.claims.as_ref().map_or(Ok(true), |claims| claims.may_write(anchor))
    }

    /// Whether the user this acts for may see an anchor, or a user's view
    /// of one: their own view of any, and another's if they've been given
    /// `/anchor/read` on it.
    pub fn may_read(&self, anchor: &Link) -> Result<bool> {
        self.claims.as_ref().map_or(Ok(true), |claims| claims.may_read(anchor))
    }

    fn put_set(&self, anchor: &Link, value: &Link, prev: &[Link]) -> Result<Link> {
        // After the latest, so it's what the anchor is even within a second
        self.set_anchor_wrote(anchor, value, prev, &[])
    }

    /// What an anchor is now, if any set says: its head, or its heads,
    /// merged, where it's forked.
    pub fn anchor_value(&self, anchor: &Link) -> Result<Option<Link>> {
        let heads = self.claims.as_ref().ok_or(Error::NoClaims)?.heads(anchor.multihash())?;
        match heads.as_slice() {
            [] => Ok(None),
            [(_, value, _)] => Ok(Some(value.clone())),
            _ => {
                Ok(Some(self.merge_heads(anchor, &heads)?))
            },
        }
    }

    /// What an anchor's shown as, as its heads say: its tree, with each
    /// version of a name in conflict beside the latest, and what's in
    /// conflict.
    pub fn anchor_view(&self, anchor: &Link) -> Result<Option<merge::View>> {
        let heads: Vec<Link> = self.claims.as_ref().ok_or(Error::NoClaims)?.heads(anchor.multihash())?.into_iter().map(|(set, ..)| set).collect();
        if heads.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.view_of(anchor, &heads)?))
    }

    /// Every set of an anchor that counts, as (set, value, at, prev), by
    /// `at`: its history, as a graph.
    pub fn sets_of(&self, anchor: &Link) -> Result<Vec<SetOf>> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.sets(anchor.multihash())
    }

    /// Walk each keep's target and anchor that holds what it reaches but
    /// was never walked for it, so what it holds counts as kept, and is
    /// this account's to read: see `ClaimStore::walk_missed_holders`.
    /// Returns how many were.
    pub fn walk_missed_holders(&self) -> Result<usize> {
        let Some(claims) = &self.claims else {
            return Ok(0);
        };
        self.db.atomically(|| claims.walk_missed_holders())
    }

    /// Say which machine this is on: its node's key.
    pub fn set_machine(&mut self, key: Link) {
        self.machine = Some(key);
    }

    /// The keys that stand for this machine: its node's, if it's been
    /// said, then the account's own, whichever a pin or a job names.
    pub fn mine(&self) -> Vec<Link> {
        let mut mine: Vec<Link> = self.machine.iter().cloned().collect();
        mine.extend(self.signer.as_ref().map(crate::keys::Key::id).filter(|key| !mine.contains(key)));
        mine
    }

    /// Whether a block's pinned on this machine, by any key of it.
    pub fn pinned_here(&self, key: Key<'_>) -> Result<bool> {
        for me in self.mine() {
            if self.pinned_on(key, &me)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Fetch what isn't here through a running node, as read: as the mount
    /// does, whose overlays and forks are of what may be only elsewhere.
    pub fn fetch_through(&mut self, fetcher: Fetcher) {
        self.fetcher = Some(fetcher);
    }

    /// Ask the node for blocks that aren't here, if this fetches through
    /// one, saying whether it could ask. In a transaction, the node's
    /// writing them would wait on it, so they're noted instead, for
    /// whoever's in it to fetch once it's over (see `take_missed`).
    pub fn fetch_missing(&self, cids: &[Link]) -> bool {
        self.ask_for_missing(cids).unwrap_or(false)
    }

    /// As `fetch_missing`, but None if nothing was asked for, rather than
    /// asked for and not fetched: so what was asked needn't be again.
    pub fn ask_for_missing(&self, cids: &[Link]) -> Option<bool> {
        let fetcher = self.fetcher.as_ref()?;
        if !self.db.conn().is_autocommit() {
            self.missed.borrow_mut().extend_from_slice(cids);
            return None;
        }
        let asking: Vec<Link> = cids.iter().filter(|cid| self.worth_asking_for(cid)).cloned().collect();
        (!asking.is_empty()).then(|| fetcher(&asking))
    }

    /// Whether to ask members for a block that isn't here: yes, unless it's
    /// reported lost and has been asked for lately.
    pub fn worth_asking_for(&self, cid: &Link) -> bool {
        if !self.lost_at(cid).is_ok_and(|at| at.is_some()) {
            return true;
        }
        let mut asked = self.lost_asked.borrow_mut();
        let due = asked.get(&cid.to_bytes()).is_none_or(|when| when.elapsed() >= ASK_FOR_LOST);
        if due {
            asked.insert(cid.to_bytes(), std::time::Instant::now());
        }
        due
    }

    /// When a block that isn't here was reported lost, if it was. One that's
    /// here isn't, whatever was said: it's turned up.
    pub fn lost_at(&self, cid: &Link) -> Result<Option<u64>> {
        if self.has(cid.multihash())? {
            return Ok(None);
        }
        self.claims.as_ref().map_or(Ok(None), |claims| claims.lost(cid.multihash()))
    }

    /// What's reported lost and isn't here, as (block, when), by multihash.
    pub fn lost_blocks(&self) -> Result<Vec<(Link, u64)>> {
        let Some(claims) = &self.claims else {
            return Ok(Vec::new());
        };
        let mut lost = claims.all_lost()?;
        lost.retain(|(cid, _)| !self.has(cid.multihash()).unwrap_or(true));
        Ok(lost)
    }

    /// Those of `lost_blocks` something kept still reaches, and how many
    /// more there are, which nothing does: missed by no one, so not worth
    /// telling anyone of.
    pub fn lost_and_kept(&self) -> Result<(Vec<(Link, u64)>, usize)> {
        let all = self.lost_blocks()?;
        let reported = all.len();
        let mut kept = Vec::new();
        for (cid, at) in all {
            if self.kept_for_acting(cid.multihash())? {
                kept.push((cid, at));
            }
        }
        let unkept = reported.saturating_sub(kept.len());
        Ok((kept, unkept))
    }

    /// What this account put here, or had copied here, that nothing known
    /// here keeps, nor is a claim: what's yet to be let go of, or what a
    /// keep does reach, through structure this node never got. Only blocks
    /// of the account's own, so asking its user's other machines about them
    /// tells no one of another's.
    pub fn unplaced(&self) -> Result<Vec<Multihash>> {
        if self.claims.is_none() {
            return Ok(Vec::new());
        }
        let keys: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT m.multihash FROM holdings h JOIN multihashes m ON m.id = h.block
                 WHERE h.uid = ?1 AND EXISTS (SELECT 1 FROM blocks b WHERE b.block = h.block)
                     AND NOT EXISTS (SELECT 1 FROM kept_reach r WHERE r.block = h.block)
                     AND NOT EXISTS (SELECT 1 FROM claims c WHERE c.claim = h.block)",
            )?
            .query_map([self.uid], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        keys.iter().map(|bytes| decode_key("router", bytes)).collect()
    }

    /// Report a block lost as of now, unless it's here or already said to be
    /// lost. Returns the claim.
    pub fn report_lost(&self, cid: &Link) -> Result<Option<Link>> {
        if self.lost_at(cid)?.is_some() || self.has(cid.multihash())? {
            return Ok(None);
        }
        let lost = crate::claim::Lost::new([cid.clone()], now()).ok_or(Error::NoClaims)?;
        self.put_claim(&Claim::Lost(lost)).map(Some)
    }

    /// Say the targets are the same, read through `lens` (see `same`),
    /// once they're checked to be: what isn't here is fetched, but for raw
    /// targets beside others, checked by their multihashes. Returns the
    /// claim.
    pub fn say_same(&self, targets: &[Link], lens: Option<&str>) -> Result<Link> {
        let same = crate::claim::Same::new(targets.iter().cloned(), lens.map(str::to_owned))
            .ok_or_else(|| Error::User("the same as what? Name two CIDs or more".into()))?;
        crate::same::check(self, same.target(), lens).map_err(|e| Error::User(e.to_string()))?;
        self.put_claim(&Claim::Same(same))
    }

    /// What's the same as a block, by same claims that count, through each
    /// lens they read it through: none for each codec's data model.
    pub fn same_as(&self, target: &Link) -> Result<Vec<(Option<String>, Vec<Link>)>> {
        let Some(claims) = &self.claims else {
            return Ok(Vec::new());
        };
        claims.same_lenses(target)?
            .into_iter()
            .map(|lens| {
                let same = claims.same_as(target, lens.as_deref())?;
                Ok((lens, same))
            })
            .collect()
    }

    /// The blocks of the same claims that count saying, through the UnixFS
    /// lens, what a whole file's CID is the same as, which this account
    /// can read: what to answer one who wants it as a block, which it
    /// isn't, so they can fetch a layout of it instead. A few at most.
    pub fn saying_same_file(&self, cid: &Link) -> Result<Vec<Block>> {
        /// Enough to name a layout, if one's here, without an answer
        /// growing with however many say so.
        const SAYING: usize = 4;
        let Some(claims) = &self.claims else {
            return Ok(Vec::new());
        };
        let mut said = Vec::new();
        for claim in claims.saying_same_of(cid, Some(crate::same::UNIXFS), SAYING)? {
            if !self.visible(claim.multihash())? {
                continue;
            }
            if let Some(block) = self.get_block(&claim)? {
                said.push(block);
            }
        }
        Ok(said)
    }

    /// Make a block, and whatever it links to, anyone's to have, in a mode
    /// (see `claim::Public`). Returns the claim's CID.
    pub fn publish(&self, target: &Link, mode: &str) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let public = crate::claim::Public::new([target.clone()], mode).ok_or_else(|| Error::User("a mode has a name".into()))?;
        // A tomb is forever, so making it public again once it's been made
        // private takes the next time that hasn't been
        let mut n = 0u64;
        let claim = loop {
            let claim = Claim::Public(public.clone().again(n));
            if !claims.retracted(&claim.cid())? {
                break claim;
            }
            n = n.saturating_add(1);
        };
        self.put_claim(&claim)
    }

    /// Take back making a block public, in whatever mode: a tomb of each
    /// public claim that counts naming it. What it links to stays public
    /// if another claim reaches it otherwise. Returns the tombs.
    pub fn unpublish(&self, target: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for public in claims.publishing(target.multihash())? {
            tombs.push(self.put_claim(&Claim::Tomb(Tomb::new([public]).ok_or(Error::NoClaims)?))?);
        }
        Ok(tombs)
    }

    /// Say these blocks, fetched from Amino, may be given back to its peers
    /// who ask for them, as `Self::shared_fetch` says.
    pub fn share_fetched(&self, blocks: &[Link]) -> Result<()> {
        self.db.atomically(|| {
            let conn = self.db.conn();
            let mut insert = conn.prepare_cached("INSERT OR IGNORE INTO shared_fetches (block) VALUES (?1)")?;
            for block in blocks {
                insert.execute([self.db.intern(block.multihash())?])?;
            }
            Ok(())
        })
    }

    /// Whether a block was fetched from Amino to be given back to whoever
    /// there asks: served, never announced.
    pub fn shared_fetch(&self, cid: &Link) -> Result<bool> {
        let Some(id) = self.db.lookup(cid.multihash())? else {
            return Ok(false);
        };
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM shared_fetches WHERE block = ?1")?.exists([id])?)
    }

    /// Call a device, by its key, this, in place of whatever it was called:
    /// a name claim targeting its key and its certificates, so it reaches
    /// every member, the next time it's named, and a tomb of each name of
    /// it that counted. Returns the name claim.
    pub fn name_device(&self, key: &Link, name: &str) -> Result<Link> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let (was, most) = claims.naming(key)?;
        let targets = std::iter::once(key.clone()).chain(claims.certificates(key)?);
        let named = crate::claim::Name::new(targets, name)
            .ok_or_else(|| Error::User(format!("a name is up to {} characters, with no tabs, newlines or spaces at either end", crate::claim::Name::LONGEST)))?
            .again(most.map_or(0, |most| most.saturating_add(1)));
        // The new name first: till the old is tombed, it's the greater
        let claim = self.put_claim(&Claim::Name(named))?;
        for old in was {
            self.put_claim(&Claim::Tomb(Tomb::new([old]).ok_or(Error::NoClaims)?))?;
        }
        Ok(claim)
    }

    /// Call a device nothing: a tomb of each name of it that counts.
    /// Returns the tombs.
    pub fn unname_device(&self, key: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for old in claims.naming(key)?.0 {
            tombs.push(self.put_claim(&Claim::Tomb(Tomb::new([old]).ok_or(Error::NoClaims)?))?);
        }
        Ok(tombs)
    }

    /// What each device is called, by its key, as the names that count for
    /// the acting account say.
    pub fn device_names(&self) -> Result<Vec<(Link, String)>> {
        self.claims.as_ref().map_or(Ok(Vec::new()), |claims| claims.names())
    }

    /// What public claims that count for the acting account make public,
    /// as (mode, root).
    pub fn public_roots(&self) -> Result<Vec<(String, Link)>> {
        self.claims.as_ref().map_or(Ok(Vec::new()), |claims| claims.public_roots())
    }

    /// What's to be announced as here, as Kubo's `roots` strategy does: what
    /// each public claim in `announce` mode names, an anchor as what it is
    /// now, every head if it's forked, and a group, such as a tag, as its
    /// members; never an identity block, which needs no announcing.
    pub fn announced(&self) -> Result<Vec<Link>> {
        let Some(claims) = &self.claims else {
            return Ok(Vec::new());
        };
        let mut announced = Vec::new();
        for (mode, target) in self.public_roots()? {
            if mode != crate::claim::Public::ANNOUNCE {
                continue;
            }
            if crate::claim::is_anchor(&target) {
                announced.extend(self.anchor_heads(&target)?.into_iter().map(|(_, value, _)| value));
                continue;
            }
            let members = claims.tagged(target.multihash())?;
            if members.is_empty() {
                announced.push(target);
            } else {
                announced.extend(members);
            }
        }
        announced.retain(|cid| cid.hashcode() != crate::block::IDENTITY);
        announced.sort_by_key(Link::to_bytes);
        announced.dedup();
        Ok(announced)
    }

    /// Whether a block's anyone's to have, as a public claim that counts
    /// for any account here says of it or what links to it: a whole file's
    /// CID, which is no block, if a layout it's said to be the same as is.
    pub fn is_public(&self, cid: &Link) -> Result<bool> {
        let Some(claims) = &self.claims else {
            return Ok(false);
        };
        if claims.is_public(cid.multihash())? {
            return Ok(true);
        }
        if cid.codec() != crate::cid::RAW_CODEC || self.has(cid.multihash())? {
            return Ok(false);
        }
        for layout in claims.same_as(cid, Some(crate::same::UNIXFS))? {
            if layout.codec() == crate::cid::DAG_PB_CODEC && claims.is_public(layout.multihash())? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Take back saying that `a` and `b` are the same, read through `lens`:
    /// a tomb of each same claim that counts of both. What else says so,
    /// by way of other blocks, stands. Returns the tombs.
    pub fn unsay_same(&self, a: &Link, b: &Link, lens: Option<&str>) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for same in claims.saying_same(a, b, lens)? {
            tombs.push(self.put_claim(&Claim::Tomb(Tomb::new([same]).ok_or(Error::NoClaims)?))?);
        }
        Ok(tombs)
    }

    /// Take back reports that a block's lost. Returns the tombs' CIDs.
    pub fn unreport_lost(&self, cid: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for lost in claims.losing(cid.multihash())? {
            tombs.push(self.put_claim(&Claim::Tomb(Tomb::new([lost]).ok_or(Error::NoClaims)?))?);
        }
        Ok(tombs)
    }

    /// A block's gone, without anyone having let go of it.
    #[cfg(test)]
    pub(crate) fn lose(&self, key: Key<'_>) -> Result<usize> {
        Ok(self.db.conn().execute("DELETE FROM blocks WHERE block = (SELECT id FROM multihashes WHERE multihash = ?1)", [key.to_bytes()])?)
    }

    /// What's gone without anyone meaning it to, by what's known here, not
    /// yet reported lost: blocks once held here, which nothing has let go of,
    /// as collecting forgets they were, that something kept still reaches. A
    /// file imported in place changed, say, or a volume's copy gone. Whether
    /// it's lost is then for whoever else might have it to say.
    ///
    /// Reached, and not only linked to: a report that a block's lost links
    /// to it too, and did for weeks after it was taken back, so a block
    /// rightly let go of was looked for and reported again.
    pub fn lost_candidates(&self) -> Result<Vec<Link>> {
        let (mut all, mut after) = (Vec::new(), Some(0));
        while let Some(from) = after {
            let (found, next) = self.lost_candidates_after(from, 4096)?;
            all.extend(found);
            after = next;
        }
        all.sort_by_key(|cid| cid.multihash().to_bytes());
        Ok(all)
    }

    /// Those of `lost_candidates` among the next `limit` blocks once held
    /// here and now not, after the one `after` names, from 0; and what to
    /// go on after, unless those were the last. There may be as many as the
    /// mesh holds elsewhere, so a node looks a page at a time.
    pub fn lost_candidates_after(&self, after: Id, limit: usize) -> Result<(Vec<Link>, Option<Id>)> {
        let rows: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT h.block, (SELECT multihash FROM multihashes WHERE id = h.block) FROM holdings h
                 WHERE h.block > ?1 AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.block = h.block) ORDER BY h.block LIMIT ?2",
            )?
            .query_map(params![after, i64::try_from(limit).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let next = rows.last().map(|(id, _)| *id);
        let mut found = Vec::new();
        for (_, bytes) in rows {
            let key = decode_key("router", &bytes)?;
            if self.has(key.as_ref())? || !self.kept_for_acting(key.as_ref())? {
                continue;
            }
            if let Some(cid) = self.cid_of(key.as_ref())?
                && self.lost_at(&cid)?.is_none()
            {
                found.push(cid);
            }
        }
        Ok((found, next))
    }

    /// What's to look for among members: what may be lost
    /// (`lost_candidates`), and what's reported lost and isn't here, to
    /// look again in case a report was wrong.
    pub fn lost_to_ask(&self) -> Result<Vec<Link>> {
        let mut blocks = self.lost_candidates()?;
        blocks.extend(self.lost_blocks()?.into_iter().map(|(cid, _)| cid));
        Ok(blocks)
    }

    /// What members said of blocks `lost_to_ask` gave, as (lost, found):
    /// those not yet reported that no member holds, every one having
    /// answered, and those reported that a member answered it holds.
    pub fn lost_verdicts(&self, blocks: &[Link], known: &crate::health::Known) -> Result<(Vec<Link>, Vec<Link>)> {
        let (mut lost, mut found) = (Vec::new(), Vec::new());
        for cid in blocks {
            let key = cid.multihash().to_bytes();
            if self.has(cid.multihash())? {
                continue;
            }
            if self.lost_at(cid)?.is_some() {
                if known.answered_holding(&key) {
                    found.push(cid.clone());
                }
            }
            else if known.none_holding(&key) {
                lost.push(cid.clone());
            }
        }
        Ok((lost, found))
    }

    /// Report lost what `lost_verdicts` found lost, and take back the
    /// reports of what it found held, at once.
    pub fn settle_lost(&mut self, lost: &[Link], found: &[Link]) -> Result<()> {
        self.batch(|catalog| {
            for cid in lost {
                catalog.report_lost(cid)?;
            }
            for cid in found {
                catalog.unreport_lost(cid)?;
            }
            Ok(())
        })
    }

    /// What was found missing in a transaction since last asked, to fetch
    /// now it's over and try again.
    pub fn take_missed(&self) -> Vec<Link> {
        std::mem::take(&mut *self.missed.borrow_mut())
    }

    /// An anchor's heads, as (set, value, at), by `at`: more than one where
    /// it's forked.
    pub fn anchor_heads(&self, anchor: &Link) -> Result<Vec<(Link, Link, u64)>> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.heads(anchor.multihash())
    }

    /// Every set of an anchor that counts, as (at, value), oldest first.
    pub fn anchor_history(&self, anchor: &Link) -> Result<Vec<(u64, Link)>> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.history(anchor.multihash())
    }

    /// The versions of an anchor to forget, to forget what it was before a
    /// time: its sets from before then, by `at`, but for its heads, which are
    /// what it is. With them, what they replaced, whenever a clock said that
    /// was: a set stops replacing what it did once it's tombed, so what's
    /// left behind would be taken for what the anchor is.
    pub fn versions_before(&self, anchor: &Link, before: u64) -> Result<Vec<SetOf>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let sets = claims.sets(anchor.multihash())?;
        let heads: std::collections::HashSet<Vec<u8>> = claims.heads(anchor.multihash())?.iter().map(|(set, ..)| set.to_bytes()).collect();
        let by_cid: std::collections::HashMap<Vec<u8>, &SetOf> = sets.iter().map(|set| (set.0.to_bytes(), set)).collect();
        let mut forgetting = std::collections::HashSet::new();
        let mut pending: Vec<&SetOf> = sets.iter().filter(|set| set.2 < before && !heads.contains(&set.0.to_bytes())).collect();
        while let Some(set) = pending.pop() {
            if forgetting.insert(set.0.to_bytes()) {
                pending.extend(set.3.iter().flatten().filter_map(|prev| by_cid.get(&prev.to_bytes()).copied()));
            }
        }
        Ok(sets.iter().filter(|set| forgetting.contains(&set.0.to_bytes())).cloned().collect())
    }

    /// Forget versions of an anchor: tomb the sets which say it was them, so
    /// what only they referenced is condemned, and collected in time. What
    /// it is now isn't changed, or nothing's done. Returns the tomb.
    pub fn forget_versions(&self, anchor: &Link, sets: &[SetOf]) -> Result<Option<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let Some(tomb) = Tomb::new(sets.iter().map(|set| set.0.clone())) else {
            return Ok(None);
        };
        self.db.atomically(|| {
            let was = claims.heads(anchor.multihash())?;
            let cid = self.put_claim(&Claim::Tomb(tomb))?;
            if claims.heads(anchor.multihash())? != was {
                return Err(Error::Invalid { store: "router", reason: format!("forgetting those would change what {anchor} is") });
            }
            Ok(Some(cid))
        })
    }

    /// Let go of an anchor, tombing every set of it, so neither it nor
    /// what it is or was is held by it any more: an anchor is held till
    /// this. Never the account's root anchor. Returns the tomb, or None if
    /// no set of it is here.
    pub fn drop_anchor(&self, anchor: &Link) -> Result<Option<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        if self.root_anchor()?.as_ref() == Some(anchor) {
            return Err(Error::Invalid { store: "router", reason: format!("{anchor} is this account's root anchor, the top of its mount") });
        }
        let Some(tomb) = Tomb::new(claims.sets(anchor.multihash())?.into_iter().map(|set| set.0)) else {
            return Ok(None);
        };
        self.put_claim(&Claim::Tomb(tomb)).map(Some)
    }

    /// Stop keeping a block, tombing every keep of it. Returns the tombs'
    /// CIDs.
    pub fn unkeep(&self, target: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for keep in claims.keeping(target.multihash())? {
            let tomb = Claim::Tomb(Tomb::new([keep]).ok_or(Error::NoClaims)?);
            tombs.push(self.put_claim(&tomb)?);
        }
        Ok(tombs)
    }

    /// Untag a block, tombing every claim tagging it with the tag. A claim
    /// is retracted whole, so whatever else one tagged is tagged again on
    /// its own. Returns the tombs' CIDs.
    pub fn untag(&self, target: &Link, tag: &Link) -> Result<Vec<Link>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let mut tombs = Vec::new();
        for (claim, group) in claims.tagging(target.multihash(), tag.multihash())? {
            let tomb = Claim::Tomb(Tomb::new([claim]).ok_or(Error::NoClaims)?);
            tombs.push(self.put_claim(&tomb)?);
            for other in group.target().iter().filter(|other| other.multihash() != target.multihash()) {
                self.tag(other, tag)?;
            }
        }
        Ok(tombs)
    }

    /// Where a block is, in attached volumes, in volume order.
    pub fn placements(&self, key: Key<'_>) -> Result<Vec<Placement>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT b.volume, f.name FROM multihashes m
             JOIN blocks b ON b.block = m.id
             JOIN forms f ON f.id = b.form
             WHERE m.multihash = ?1",
        )?;
        let rows = stmt.query_map([key.to_bytes()], |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?)))?;
        let mut found = Vec::new();
        for row in rows {
            let (id, form) = row?;
            if let Some(volume) = self.ids.iter().position(|&attached| attached == id) {
                found.push((volume, form));
            }
        }
        found.sort();
        Ok(found)
    }

    /// Which form a block is in, in the first attached volume that has it.
    pub fn store_of(&self, key: Key<'_>) -> Result<Option<String>> {
        Ok(self.placements(key)?.into_iter().next().map(|(_, form)| form))
    }

    fn named(&self, (volume, form): &Placement) -> Result<&dyn Store> {
        self.volumes
            .get(*volume)
            .and_then(|v| v.form(form))
            .ok_or_else(|| Error::UnknownStore(form.clone()))
    }

    /// Put a block, returning the name of the store it's in.
    pub fn put_block(&self, block: &Block, version: CidVersion) -> Result<String> {
        self.put_block_from(block, version, Provenance::Unknown)
    }

    /// Put a block along with where its bytes came from.
    ///
    /// A block already present stays where it is, but its store hears of
    /// the provenance too: an offset store can then keep a block as part
    /// of several files, and serve it while any of them is unchanged.
    pub fn put_block_from(&self, block: &Block, version: CidVersion, provenance: Provenance<'_>) -> Result<String> {
        let key = block.cid().multihash();
        // An identity block is its CID, so there's nothing to keep, unless
        // it's a dissolved claim, which the claim store keeps as rows
        if key.code() == IDENTITY {
            if let Some(claims) = &self.claims
                && claims.put(block)? == Put::Stored
            {
                return Ok(claims.name().to_owned());
            }
            return Ok("identity".to_owned());
        }
        // A leaf's written where it goes before the transaction, not in it:
        // on a remote volume it's an upload, which every other writer would
        // wait out. One placed meanwhile by another writer is a copy too
        let early = if block.cid().codec() == crate::cid::RAW_CODEC && self.placements(key)?.is_empty() {
            self.place_leaf(block, provenance)?
        } else {
            None
        };
        self.put_placed(block, version, provenance, early)
    }

    /// Put blocks as `put_block` does each, those leaves bound for a store
    /// where writing's slow written there together, several at once: a
    /// push to a node whose space costs least on Google Drive was written
    /// a block at a time, where several at once go about eight times as
    /// fast. Returns the store each went to. A node writes them in another
    /// thread, with `start_putting`, `Upload::run` and `finish_putting`.
    pub fn put_blocks(&self, blocks: &[(&Block, CidVersion)]) -> Result<Vec<String>> {
        let (placed, upload) = self.start_putting(&blocks.iter().map(|&(block, _)| block).collect::<Vec<_>>())?;
        self.put_uploaded(blocks, placed, upload.run())
    }

    /// Put blocks as `put_blocks` does, with what's been uploaded of them.
    pub fn put_uploaded(&self, blocks: &[(&Block, CidVersion)], mut placed: Placed, uploaded: Uploaded) -> Result<Vec<String>> {
        self.finish_putting(&mut placed, uploaded);
        blocks.iter().zip(placed.0).map(|(&(block, version), early)| {
            if early.is_some() { self.put_placed(block, version, Provenance::Unknown, early) } else { self.put_block_from(block, version, Provenance::Unknown) }
        }).collect()
    }

    /// Put a block as `put_block_from` does, with where it's been written
    /// already, if anywhere, to be recorded.
    fn put_placed(&self, block: &Block, version: CidVersion, provenance: Provenance<'_>, early: Option<Placement>) -> Result<String> {
        let key = block.cid().multihash();
        let prefix = cid_prefix(block.cid(), version);
        self.db.atomically(|| {
            let id = self.db.intern(key)?;
            let new_cid = self.db.conn()
                .prepare_cached("INSERT OR IGNORE INTO block_cids (block, prefix) VALUES (?1, ?2)")?
                .execute(params![id, prefix])? > 0;
            let placed = if let Some(placed) = self.placements(key)?.into_iter().next() {
                if let Some(early) = &early {
                    self.record(id, early)?;
                }
                if provenance != Provenance::Unknown {
                    self.named(&placed)?.put_from(block, provenance)?;
                }
                self.index_claim(id, block)?;
                placed
            }
            else {
                let placed = match early {
                    Some(placed) => placed,
                    None => self.place(block, provenance)?,
                };
                self.record(id, &placed)?;
                self.commits.borrow_mut().arrived(block);
                placed
            };
            // Read under each codec it's put with, since that's what says
            // where its links are
            if new_cid && self.named(&placed)?.refs().is_none() {
                self.index_links(id, block.cid().codec(), block.data())?;
            }
            if new_cid {
                for to in followed(block.cid().codec(), block.data()) {
                    self.index_followed(id, &to)?;
                }
            }
            // What's under it is public if it is
            if new_cid && let Some(claims) = &self.claims {
                claims.arrived(id)?;
            }
            self.db.conn()
                .prepare_cached(
                    "INSERT INTO holdings (uid, block, since, size) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (uid, block) DO UPDATE SET since = excluded.since, size = excluded.size",
                )?
                .execute(params![self.uid, id, i64::try_from(now()).unwrap_or(i64::MAX), i64::try_from(block.data().len()).unwrap_or(i64::MAX)])?;
            Ok(placed.1)
        })
    }

    /// Index the links of a block in a store which doesn't. A block that
    /// can't be read under its codec has none.
    fn index_links(&self, id: Id, codec: u64, data: &[u8]) -> Result<()> {
        let Ok(links) = crate::links::links(codec, data) else {
            return Ok(());
        };
        let mut stmt = self.db.conn().prepare_cached("INSERT OR IGNORE INTO refs (source, target) VALUES (?1, ?2)")?;
        for link in links {
            stmt.execute(params![id, self.db.intern(link.multihash())?])?;
        }
        Ok(())
    }

    /// Whether a change to what's in the repo has been made.
    fn migrated(&self, name: &str) -> Result<bool> {
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM migrations WHERE name = ?1")?.exists([name])?)
    }

    /// Make a change to what's in the repo once, if it hasn't been.
    fn migrate<T>(&self, name: &str, change: impl FnOnce(&Self) -> Result<T>) -> Result<()> {
        if self.migrated(name)? {
            return Ok(());
        }
        self.db.atomically(|| {
            change(self)?;
            self.db.conn()
                .prepare_cached("INSERT INTO migrations (name, at) VALUES (?1, ?2)")?
                .execute(params![name, i64::try_from(now()).unwrap_or(i64::MAX)])?;
            Ok(())
        })
    }

    /// Record the paths in the repo from its directory (see `Db::path_to`),
    /// where they were whole, wherever the repo was when they were
    /// recorded: a work directory is `work/` and its anchor there.
    fn record_paths_inside(&self) -> Result<()> {
        let conn = self.db.conn();
        let overlays: Vec<(Vec<u8>, Vec<u8>)> = conn
            .prepare_cached("SELECT anchor, path FROM mounts WHERE overlay")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut repos: std::collections::BTreeSet<PathBuf> = self.db.0.dirs.iter().cloned().collect();
        for (anchor, path) in overlays {
            let (Ok(cid), path) = (Link::decode(&anchor), path_from(&path)) else {
                continue;
            };
            let inside = Path::new("work").join(cid.to_string());
            if path.is_absolute() && path.ends_with(&inside) {
                repos.extend(path.ancestors().nth(2).map(Path::to_path_buf));
                conn.prepare_cached("UPDATE mounts SET path = ?1 WHERE anchor = ?2")?.execute(params![path_bytes(&inside), anchor])?;
            }
        }
        for repo in repos {
            let work = path_bytes(&repo.join("work/")).to_vec();
            let from = path_bytes(&repo).len().saturating_add(2);
            conn.prepare_cached("UPDATE OR REPLACE external_files SET path = substr(path, ?1) WHERE substr(path, 1, ?2) = ?3")?
                .execute(params![i64::try_from(from).unwrap_or(i64::MAX), i64::try_from(work.len()).unwrap_or(i64::MAX), work])?;
        }
        Ok(())
    }

    /// Note a mount point's link to the anchor it mounts, or a view's to
    /// what it's of, as a link: what keeps a directory keeps those.
    fn index_followed(&self, id: Id, to: &Link) -> Result<()> {
        self.db.conn()
            .prepare_cached("INSERT OR IGNORE INTO refs (source, target) VALUES (?1, ?2)")?
            .execute(params![id, self.db.intern(to.multihash())?])?;
        if let Some(claims) = &self.claims {
            claims.note_view(to)?;
        }
        Ok(())
    }

    /// Note every mount point and linked view the UnixFS store holds, as a
    /// link to what it's followed to. Returns how many there are.
    fn index_mount_points(&self) -> Result<usize> {
        let found: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare(&format!(
                "SELECT block, data FROM unixfs_nodes WHERE type = {} AND (substr(data, 1, 9) = CAST('/anchors/' AS BLOB) OR substr(data, 1, 5) = CAST('/cid/' AS BLOB))",
                u64::from(crate::unixfs::DataType::Symlink)
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut count = 0usize;
        for (id, target) in found {
            let followed = symlink_followed(&target);
            for to in &followed {
                self.index_followed(id, to)?;
            }
            if !followed.is_empty() {
                count = count.saturating_add(1);
            }
        }
        Ok(count)
    }

    /// Keep the root anchor of who this acts for, if it isn't kept: what it
    /// names, and what they mount, is kept through it. Returns the keep's
    /// CID, if it made one.
    pub fn keep_root(&self) -> Result<Option<Link>> {
        let (Some(root), Some(claims)) = (self.root_anchor()?, &self.claims) else {
            return Ok(None);
        };
        if claims.kept(root.multihash())? {
            return Ok(None);
        }
        self.keep(&root).map(Some)
    }

    /// Every CID a block was put under.
    pub fn cids(&self, key: Key<'_>) -> Result<Vec<Link>> {
        // An identity multihash with no codec on record: a dissolved claim,
        // if it's one
        if key.code() == IDENTITY {
            return Ok(crate::claim::dissolved_cid(key.digest_ref())
                .filter(|cid| crate::claim::dissolved(cid).is_some())
                .into_iter()
                .collect());
        }
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT c.prefix FROM multihashes m JOIN block_cids c ON c.block = m.id WHERE m.multihash = ?1 ORDER BY c.prefix",
        )?;
        let rows = stmt.query_map([key.to_bytes()], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|prefix| {
            let cid = [prefix?, key.to_bytes()].concat();
            Link::decode(&cid).map_err(|e| Error::Invalid { store: "router", reason: format!("CID: {e:?}") })
        })
        .collect()
    }

    /// Index a block as being in a volume, returning whether it's new
    /// there.
    fn record(&self, id: Id, (volume, form): &Placement) -> Result<bool> {
        let v = *volume;
        let volume = self.ids.get(v).ok_or_else(|| Error::UnknownStore(form.clone()))?;
        let added = self.db.conn()
            .prepare_cached("INSERT OR IGNORE INTO blocks (block, volume, form) SELECT ?1, ?2, id FROM forms WHERE name = ?3")?
            .execute(params![id, volume, form])?;
        if added > 0 && let Some(db) = self.foreign_db(v) {
            self.share_cids(id, db)?;
        }
        Ok(added > 0)
    }

    /// Tell a database volume the CIDs a block was put with, so whoever
    /// catches up with it can read its links.
    fn share_cids(&self, id: Id, db: &Db) -> Result<()> {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached("SELECT m.multihash, c.prefix FROM block_cids c JOIN multihashes m ON m.id = c.block WHERE c.block = ?1")?
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (key, prefix) in rows {
            let theirs = db.intern(decode_key("router", &key)?.as_ref())?;
            db.conn()
                .prepare_cached("INSERT OR IGNORE INTO block_cids (block, prefix) VALUES (?1, ?2)")?
                .execute(params![theirs, prefix])?;
        }
        Ok(())
    }

    /// Place a block: a leaf where space costs least (see `room`), and
    /// anything else, or a leaf with nowhere taking copies with room for
    /// it, offered to each store in turn.
    fn place(&self, block: &Block, provenance: Provenance<'_>) -> Result<Placement> {
        if block.cid().codec() == crate::cid::RAW_CODEC
            && let Some(placed) = self.place_leaf(block, provenance)?
        {
            return Ok(placed);
        }
        for &(volume, store) in &self.placement {
            let Some(store) = self.volumes.get(volume).and_then(|v| v.stores().get(store)) else {
                continue;
            };
            if store.put_from(block, provenance)? == Put::Stored {
                return Ok((volume, store.name().to_owned()));
            }
        }
        Err(Error::Unplaced(block.cid().to_string()))
    }

    /// Get a block, verifying its bytes against its CID.
    pub fn get_block(&self, cid: &Link) -> Result<Option<Block>> {
        let Some(data) = self.get(cid.multihash())? else {
            return Ok(None);
        };
        let cid: Cidv1 = cid.clone().into();
        Block::verify(cid.clone(), data.into_boxed_slice())
            .map(Some)
            .map_err(|_| Error::Corrupt(cid.to_string()))
    }

    /// Rebuild placement from the attached volumes, returning how many
    /// placements it found. Within a volume, earlier stores win if more
    /// than one has a block. What's known of volumes which aren't attached
    /// is kept.
    pub fn reindex(&self) -> Result<usize> {
        self.db.atomically(|| {
            for store in self.volumes.iter().flat_map(Volume::stores) {
                store.rescan()?;
            }
            let conn = self.db.conn();
            let mut forget = conn.prepare_cached("DELETE FROM blocks WHERE volume = ?1")?;
            for id in &self.ids {
                forget.execute([id])?;
            }
            // Links read from blocks only elsewhere can't be read again
            conn.execute_batch("DELETE FROM refs WHERE source NOT IN (SELECT block FROM blocks);")?;
            let mut count = 0usize;
            for (v, volume) in self.volumes.iter().enumerate() {
                // The catalog keeps the links of what's in other databases
                // too, so they're known while those are detached
                let foreign = self.foreign_db(v);
                if let (Some(db), Some(id)) = (foreign, self.ids.get(v)) {
                    conn.prepare_cached("UPDATE volumes SET cursor = ?1 WHERE id = ?2")?.execute([volume::generation(db)?, *id])?;
                }
                for store in volume.stores() {
                    for key in store.keys()? {
                        let id = self.db.intern(key.as_ref())?;
                        if key.code() == IDENTITY {
                            self.index_found_claim(store.as_ref(), id, key.as_ref())?;
                            continue;
                        }
                        if !self.record(id, &(v, store.name().to_owned()))? {
                            continue;
                        }
                        count = count.saturating_add(1);
                        if store.refs().is_none() || foreign.is_some() {
                            self.reindex_links(store.as_ref(), id, key.as_ref())?;
                            self.index_found_claim(store.as_ref(), id, key.as_ref())?;
                        }
                    }
                }
            }
            self.index_mount_points()?;
            conn.execute_batch("DELETE FROM uses WHERE block NOT IN (SELECT block FROM blocks);")?;
            Ok(count)
        })
    }

    /// Index a block's links again, under every codec it was put with.
    /// Raw blocks have none, so they're never read, which matters for
    /// offset blocks whose files may be gone.
    fn reindex_links(&self, store: &dyn Store, id: Id, key: Key<'_>) -> Result<()> {
        let codecs: Vec<u64> = self.cids(key)?.iter().map(BaseCid::codec).filter(|&c| c != crate::cid::RAW_CODEC).collect();
        if codecs.is_empty() {
            return Ok(());
        }
        let Some(data) = store.get(key)? else {
            return Ok(());
        };
        for codec in codecs {
            self.index_links(id, codec, &data)?;
        }
        Ok(())
    }

    /// How many blocks each volume holds in each form, by the index,
    /// attached or not.
    pub fn stats(&self) -> Result<Vec<(String, String, u64)>> {
        let mut stmt = self.db.conn().prepare(
            "SELECT v.name, f.name, count(*) FROM blocks b
             JOIN volumes v ON v.id = b.volume JOIN forms f ON f.id = b.form
             GROUP BY v.id, f.id ORDER BY v.name, f.name",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)?)))?;
        rows.map(|row| {
            let (volume, form, count) = row?;
            Ok((volume, form, u64::try_from(count).unwrap_or_default()))
        })
        .collect()
    }
}

impl BlockIndex for Catalog {
    /// Identity blocks are always had: they're their CIDs.
    fn has(&self, key: Key<'_>) -> Result<bool> {
        Ok(key.code() == IDENTITY || self.db.conn()
            .prepare_cached("SELECT 1 FROM multihashes m JOIN blocks b ON b.block = m.id WHERE m.multihash = ?1")?
            .exists([key.to_bytes()])?)
    }

    fn keys(&self) -> Result<Vec<Multihash>> {
        query_keys(&self.db, "router", "SELECT m.multihash FROM multihashes m WHERE m.id IN (SELECT block FROM blocks)")
    }
}

impl BlockSource for Catalog {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> {
        if key.code() == IDENTITY {
            return Ok(Some(key.digest_ref().to_vec()));
        }
        let placements = self.placements(key)?;
        if placements.is_empty() && self.has(key)? {
            return Err(Error::Unattached(format!("{key:?}")));
        }
        // Any copy will do; a failure is reported only if none can be read
        let mut failure = None;
        for placed in &placements {
            match self.named(placed)?.get(key) {
                Ok(Some(data)) => return Ok(Some(data)),
                Ok(None) => {},
                Err(e) => { failure.get_or_insert(e); },
            }
        }
        failure.map_or(Ok(None), Err)
    }
}

/// Every block in the repo with a link to a multihash, whichever store
/// holds it.
impl RefIndex for Catalog {
    fn link_names(&self, key: Key<'_>) -> Result<Vec<(Vec<u8>, u64)>> {
        let mut names: std::collections::BTreeMap<Vec<u8>, u64> = std::collections::BTreeMap::new();
        for store in self.volumes.iter().flat_map(Volume::stores) {
            if let Some(refs) = store.refs() {
                for (name, count) in refs.link_names(key)? {
                    let total = names.entry(name).or_default();
                    *total = total.saturating_add(count);
                }
            }
        }
        Ok(names.into_iter().collect())
    }

    fn backrefs(&self, key: Key<'_>) -> Result<Vec<Multihash>> {
        let mut found = std::collections::BTreeMap::new();
        for store in self.volumes.iter().flat_map(Volume::stores) {
            if let Some(refs) = store.refs() {
                found.extend(refs.backrefs(key)?.into_iter().map(|mh| (mh.to_bytes(), mh)));
            }
        }
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT s.multihash FROM multihashes t
             JOIN refs r ON r.target = t.id
             JOIN multihashes s ON s.id = r.source
             WHERE t.multihash = ?1",
        )?;
        for bytes in stmt.query_map([key.to_bytes()], |row| row.get::<_, Vec<u8>>(0))? {
            let mh = decode_key("router", &bytes?)?;
            found.insert(mh.to_bytes(), mh);
        }
        Ok(found.into_values().collect())
    }
}

/// Routing stores compose: one can be a store within another.
impl BlockStore for Catalog {
    fn put(&self, block: &Block) -> Result<Put> {
        self.put_from(block, Provenance::Unknown)
    }

    fn put_from(&self, block: &Block, provenance: Provenance<'_>) -> Result<Put> {
        match self.put_block_from(block, CidVersion::V1, provenance) {
            Ok(_) => Ok(Put::Stored),
            Err(Error::Unplaced(_)) => Ok(Put::Declined),
            Err(e) => Err(e),
        }
    }
}

/// For the importer, which only makes CIDv1. Blocks are copied in as
/// they come; see `Copying` and `InPlace` for sinks which keep files whole.
impl BlockSink for Catalog {
    fn put(&mut self, block: Block) -> io::Result<()> {
        self.put_block(&block, CidVersion::V1).map_err(io::Error::other)?;
        self.breathe().map_err(io::Error::other)
    }

    /// One that can't be had is said once, and what it would cut is cut by
    /// size, or what it would say left unsaid: a save isn't refused for it.
    fn program(&mut self, folder: &str, name: &str) -> io::Result<Option<std::sync::Arc<crate::view::wasm::Program>>> {
        static SAID: std::sync::Mutex<std::collections::BTreeSet<(String, String)>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
        let chunkers = folder == crate::fs::CHUNKERS;
        let named = if chunkers { crate::fs::chunker_named(self, name) } else { crate::fs::extractor_named(self, name) };
        let why = match named {
            Ok(Some(program)) => return Ok(Some(program)),
            Ok(None) => format!("no program {name:?} in the soup's {folder}/"),
            Err(e) => format!("{folder}/{name}: {e}"),
        };
        if SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert((folder.to_owned(), name.to_owned())) {
            let so = if chunkers { "what the rules say it cuts is cut by size" } else { "what the rules say it reads goes without" };
            eprintln!("{why}: {so}");
        }
        Ok(None)
    }
}

/// Stores of a router may be shared with it.
impl<T: Store + ?Sized> Store for Rc<T> {
    fn name(&self) -> &'static str { (**self).name() }
    fn refs(&self) -> Option<&dyn RefIndex> { (**self).refs() }
    fn catch_up(&self, take: &mut dyn FnMut(Changes) -> Result<()>) -> Result<()> { (**self).catch_up(take) }
    fn rescan(&self) -> Result<()> { (**self).rescan() }
    fn remove(&self, key: Key<'_>) -> Result<Option<u64>> { (**self).remove(key) }
    fn size_of(&self, key: Key<'_>) -> Result<Option<u64>> { (**self).size_of(key) }
    fn is_delta(&self, key: Key<'_>) -> Result<bool> { (**self).is_delta(key) }
}

impl<T: BlockIndex + ?Sized> BlockIndex for Rc<T> {
    fn has(&self, key: Key<'_>) -> Result<bool> { (**self).has(key) }
    fn keys(&self) -> Result<Vec<Multihash>> { (**self).keys() }
}

impl<T: BlockSource + ?Sized> BlockSource for Rc<T> {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> { (**self).get(key) }
}

impl<T: BlockStore + ?Sized> BlockStore for Rc<T> {
    fn put(&self, block: &Block) -> Result<Put> { (**self).put(block) }
    fn put_from(&self, block: &Block, provenance: Provenance<'_>) -> Result<Put> {
        (**self).put_from(block, provenance)
    }
    fn put_many(&self, blocks: &[&Block]) -> Vec<Result<Put>> { (**self).put_many(blocks) }
    fn to_write(&self, block: &Block) -> Result<Option<Put>> { (**self).to_write(block) }
    fn writer(&self) -> Option<Writer> { (**self).writer() }
    fn wrote(&self, block: &Block, wrote: Wrote) -> Result<Put> { (**self).wrote(block, wrote) }
}

/// What a UnixFS symlink's followed to, if it's one that is: the anchor a
/// mount point mounts (`/anchors/<anchor>`), or what a view is of, and the
/// view, if that's a program (see `view::needs`).
fn symlink_followed(target: &[u8]) -> Vec<Link> {
    crate::claim::anchor_target(target).map_or_else(|| crate::view::needs(target), |anchor| vec![anchor])
}

/// What a block's followed to, if it's a mount point or a linked view.
pub fn followed(codec: u64, data: &[u8]) -> Vec<Link> {
    let target = || {
        let node = (codec == crate::cid::DAG_PB_CODEC).then(|| crate::pb::PbNode::decode(data).ok())??;
        crate::unixfs::DataBuf::decode(node.data?).ok().filter(|unixfs| unixfs.data_type == crate::unixfs::DataType::Symlink)?.data.map(|target| symlink_followed(&target))
    };
    target().unwrap_or_default()
}

fn io_error(e: Error) -> io::Error {
    io::Error::other(e)
}

/// Imports files in place, keeping their leaves as ranges of the files
/// themselves (`hk add --nocopy`). Each file is hashed whole as its leaves
/// go by, and must be unchanged by the end.
pub struct InPlace<'a> {
    router: &'a mut Catalog,
    file: Option<(Fingerprint, Whole)>,
    /// What files were imported as before, which are unchanged since.
    previous: std::collections::HashMap<PathBuf, crate::dag::DagLink>,
}

impl<'a> InPlace<'a> {
    pub fn new(router: &'a mut Catalog) -> Self {
        Self { router, file: None, previous: std::collections::HashMap::new() }
    }

    /// Importing again, taking what files were imported as before for what
    /// they are now, without reading them, if they're unchanged.
    #[must_use]
    pub fn again(mut self, previous: std::collections::HashMap<PathBuf, crate::dag::DagLink>) -> Self {
        self.previous = previous;
        self
    }
}

impl BlockSink for InPlace<'_> {
    fn put(&mut self, block: Block) -> io::Result<()> {
        BlockSink::put(self.router, block)
    }

    fn program(&mut self, folder: &str, name: &str) -> io::Result<Option<std::sync::Arc<crate::view::wasm::Program>>> {
        self.router.program(folder, name)
    }

    fn put_from(&mut self, block: Block, provenance: Provenance<'_>) -> io::Result<()> {
        if let (Some((_, whole)), Provenance::FileRange { offset, .. }) = (&mut self.file, provenance) {
            whole.push(offset, block.data())?;
        }
        self.router.put_block_from(&block, CidVersion::V1, provenance).map(drop).map_err(io_error)
    }

    fn begin_file(&mut self, path: &Path) -> io::Result<()> {
        self.router.breathe().map_err(io_error)?;
        let fingerprint = Fingerprint::read(path)
            .ok_or_else(|| io::Error::other(format!("can't fingerprint {}", path.display())))?;
        self.file = Some((fingerprint, Whole::default()));
        Ok(())
    }

    fn unchanged(&mut self, path: &Path) -> io::Result<Option<DagLink>> {
        Ok(self.previous.get(path).cloned())
    }

    fn end_file(&mut self, path: &Path, _root: &DagLink) -> io::Result<()> {
        let (Some((fingerprint, whole)), Some(offsets)) = (self.file.take(), &self.router.offsets) else {
            return Ok(());
        };
        if Fingerprint::read(path) != Some(fingerprint) {
            return Err(io::Error::other(format!("{} changed while it was being imported", path.display())));
        }
        let len = whole.len();
        let blob = whole.finish();
        offsets.settle(path, blob.as_ref(), len, &Location::External { path, fingerprint }).map(drop).map_err(io_error)
    }
}

/// Imports files as copies, so nothing is kept as part of the originals.
///
/// A file of more than one leaf and more than the shards' threshold is
/// kept whole in the shards, written as its leaves go by, and its leaves
/// become ranges of it; the rest are copied block by block.
pub struct Copying<'a> {
    router: &'a mut Catalog,
    file: Option<Keeping>,
}

/// A file being imported which may be kept whole.
struct Keeping {
    whole: Whole,
    /// Leaves held back until the file is known to be worth keeping, and
    /// their offsets.
    held: Vec<(Block, u64)>,
    /// The file being written, once it's worth keeping.
    temp: Option<tempfile::NamedTempFile>,
}

impl<'a> Copying<'a> {
    pub const fn new(router: &'a mut Catalog) -> Self {
        Self { router, file: None }
    }
}

impl BlockSink for Copying<'_> {
    fn put(&mut self, block: Block) -> io::Result<()> {
        BlockSink::put(self.router, block)
    }

    fn program(&mut self, folder: &str, name: &str) -> io::Result<Option<std::sync::Arc<crate::view::wasm::Program>>> {
        self.router.program(folder, name)
    }

    fn put_from(&mut self, block: Block, provenance: Provenance<'_>) -> io::Result<()> {
        let (Some(file), Some(shards), Provenance::FileRange { path, offset }) =
            (&mut self.file, &self.router.shards, provenance)
        else {
            return BlockSink::put(self.router, block);
        };
        file.whole.push(offset, block.data())?;
        if let Some(temp) = &mut file.temp {
            io::Write::write_all(temp, block.data())?;
            return self.router.put_block_from(&block, CidVersion::V1, provenance).map(drop).map_err(io_error);
        }
        file.held.push((block, offset));
        let threshold = shards.threshold.map_or(0, |threshold| u64::try_from(threshold).unwrap_or(u64::MAX));
        if file.held.len() < 2 || file.whole.len() <= threshold {
            return Ok(());
        }
        let mut temp = shards.temp().map_err(io_error)?;
        for (leaf, offset) in std::mem::take(&mut file.held) {
            io::Write::write_all(&mut temp, leaf.data())?;
            self.router.put_block_from(&leaf, CidVersion::V1, Provenance::FileRange { path, offset }).map_err(io_error)?;
        }
        file.temp = Some(temp);
        Ok(())
    }

    fn begin_file(&mut self, _path: &Path) -> io::Result<()> {
        self.router.breathe().map_err(io_error)?;
        self.file = Some(Keeping { whole: Whole::default(), held: Vec::new(), temp: None });
        Ok(())
    }

    fn end_file(&mut self, path: &Path, root: &DagLink) -> io::Result<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let (Some(temp), Some(shards), Some(offsets)) = (file.temp, &self.router.shards, &self.router.offsets) else {
            // Not worth keeping whole
            for (leaf, _) in file.held {
                BlockSink::put(self.router, leaf)?;
            }
            return Ok(());
        };
        let len = file.whole.len();
        let blob = file.whole.finish();
        let keep = || {
            shards.persist(temp, blob.as_ref())?;
            let ranges = offsets.settle(path, blob.as_ref(), len, &Location::Kept)?;
            // Every leaf was already stored some other way
            if ranges == 0 && self.router.store_of(blob.as_ref())?.is_none() {
                return shards.forget(blob.as_ref());
            }
            shards.record_root(blob.as_ref(), root.cid.multihash())?;
            self.router.say_kept_root(blob.as_ref(), &root.cid.clone().into())
        };
        keep().map_err(io_error)
    }
}

#[cfg(test)]
pub(crate) mod tests;
