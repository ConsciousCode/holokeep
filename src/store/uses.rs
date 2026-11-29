//! What a block's worth to this node for being used: here, `ℓ`, and to
//! Amino's peers, what's served them.
//!
//! Each is a count of uses fading as `ttl` goes by, so a block used at a
//! steady rate is worth about how many times it's used in a `ttl`. Trim
//! weighs `ℓ` beside what a copy adds to durability (see `balance`).
//!
//! A use here is a block read through the catalog for this node's own
//! ends: a mount, `hk cat`, a CAR exported, the gateway. What's read to
//! serve members or Amino, or to audit, isn't one: those go round the
//! reads counted here. What's served to a peer on Amino is counted apart,
//! as `served`, each serve weighing what that peer's credit is (see
//! `net::credit`): the public's demand, never mixed with this node's.
//!
//! Only leaves are counted, being what trim may let go of: structure
//! stays wherever it's linked. A block's counts go with its last copy
//! here; brought back, they start again.
//!
//! Uses are noted in memory and written now and then, in one
//! transaction, never waiting for another writer: what can't be written
//! now is written next time. A block used again within `GAP` of its last
//! use noted, here or by the same peer, isn't used again, so a file read
//! twice at once is one use of each of its leaves.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension as _, params};

use super::{Db, Result, now};

/// The table, in the catalog's database.
pub const SCHEMA: &str = "
    -- What each leaf here has been used: how many times here, and how
    -- much by Amino's peers, by their credit, each use fading over the
    -- ttl, as of when it was last used.
    CREATE TABLE IF NOT EXISTS uses (
        block INTEGER PRIMARY KEY REFERENCES multihashes (id),
        score REAL NOT NULL,
        at INTEGER NOT NULL,
        served REAL NOT NULL DEFAULT 0
    );";

/// Bring a table from before `served` up to it.
pub fn migrate(db: &Db) -> Result<()> {
    if !db.conn().prepare("SELECT 1 FROM pragma_table_info('uses') WHERE name = 'served'")?.exists([])? {
        db.conn().execute_batch("ALTER TABLE uses ADD COLUMN served REAL NOT NULL DEFAULT 0")?;
    }
    Ok(())
}

/// How long uses are noted before they're written.
const FLUSH: Duration = Duration::from_secs(5);

/// How soon after a use another of the same block, by the same user,
/// counts.
const GAP: Duration = Duration::from_mins(1);

/// The forms a leaf may be in, which trim could let go of.
const LEAF_FORMS: &str = "'raw', 'flatfs', 'offset'";

/// A block's uses noted since they were last written.
#[derive(Debug, Clone, Copy, Default)]
struct Noted {
    here: bool,
    served: f64,
}

/// Uses noted, not yet written.
#[derive(Debug)]
pub struct Uses {
    pending: BTreeMap<Vec<u8>, Noted>,
    /// When each block was last used, by whom (an Amino peer's id, or
    /// nothing for here), so a use within `GAP` isn't counted again.
    last: HashMap<(Vec<u8>, Vec<u8>), Instant>,
    since: Option<Instant>,
    /// How long a use takes to fade to `1/e`: the ttl.
    life: Duration,
}

impl Uses {
    pub fn new(life: Duration) -> Self {
        Self { pending: BTreeMap::new(), last: HashMap::new(), since: None, life }
    }

    pub const fn life(&self) -> Duration {
        self.life
    }

    /// Note a use of a block, by its multihash: here, or with `by` an
    /// Amino peer's id, served it, weighing `credit`.
    pub fn note(&mut self, key: Vec<u8>, by: Option<(&[u8], f64)>) {
        let now = Instant::now();
        let who = by.map_or_else(Vec::new, |(peer, _)| peer.to_vec());
        if self.last.get(&(key.clone(), who.clone())).is_some_and(|at| now.saturating_duration_since(*at) < GAP) {
            return;
        }
        self.last.insert((key.clone(), who), now);
        self.since.get_or_insert(now);
        let noted = self.pending.entry(key).or_default();
        match by {
            None => noted.here = true,
            Some((_, credit)) => noted.served += credit,
        }
    }

    /// Whether what's noted has waited long enough to be written.
    pub fn due(&self) -> bool {
        self.since.is_some_and(|since| since.elapsed() >= FLUSH)
    }

    /// Write what's noted, if no one else is writing and `db` isn't in a
    /// transaction; else keep it for next time.
    pub fn flush(&mut self, db: &Db) -> Result<()> {
        let now = Instant::now();
        self.last.retain(|_, at| now.saturating_duration_since(*at) < GAP);
        if self.pending.is_empty() || !db.conn().is_autocommit() {
            return Ok(());
        }
        let conn = db.conn();
        let wait: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        conn.busy_timeout(Duration::ZERO)?;
        let written = db.atomically(|| write(db, &self.pending, self.life, super::now()));
        conn.busy_timeout(Duration::from_millis(u64::try_from(wait).unwrap_or(0)))?;
        match written {
            Err(e) if e.is_busy() => Ok(()),
            Err(e) => Err(e),
            Ok(()) => {
                self.pending.clear();
                self.since = None;
                Ok(())
            },
        }
    }
}

/// A count as of `at`, faded to `now`.
fn faded(score: f64, at: i64, now: u64, life: Duration) -> f64 {
    let gone = u64::try_from(at).map_or(0, |at| now.saturating_sub(at));
    let life = life.as_secs_f64().max(1.0);
    score * (-Duration::from_secs(gone).as_secs_f64() / life).exp()
}

fn write(db: &Db, noted: &BTreeMap<Vec<u8>, Noted>, life: Duration, now: u64) -> Result<()> {
    let conn = db.conn();
    let at = i64::try_from(now).unwrap_or(i64::MAX);
    let mut find = conn.prepare_cached(&format!(
        "SELECT m.id, u.score, u.served, u.at FROM multihashes m LEFT JOIN uses u ON u.block = m.id
         WHERE m.multihash = ?1
           AND EXISTS (SELECT 1 FROM blocks b JOIN forms f ON f.id = b.form WHERE b.block = m.id AND f.name IN ({LEAF_FORMS}))"
    ))?;
    let mut put = conn.prepare_cached("INSERT OR REPLACE INTO uses (block, score, served, at) VALUES (?1, ?2, ?3, ?4)")?;
    for (key, noted) in noted {
        let Some((id, score, served, was)) = find.query_row([key], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<f64>>(1)?, row.get::<_, Option<f64>>(2)?, row.get::<_, Option<i64>>(3)?))).optional()? else {
            continue;
        };
        let was = was.unwrap_or(at);
        let score = faded(score.unwrap_or_default(), was, now, life) + if noted.here { 1.0 } else { 0.0 };
        let served = faded(served.unwrap_or_default(), was, now, life) + noted.served;
        put.execute(params![id, score, served, at])?;
    }
    Ok(())
}

/// What a block's uses are worth now: here, `ℓ`, and to Amino's peers;
/// nothing if it's had none.
pub fn values(db: &Db, id: i64, life: Duration) -> Result<(f64, f64)> {
    let found: Option<(f64, f64, i64)> = db.conn().prepare_cached("SELECT score, served, at FROM uses WHERE block = ?1")?.query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).optional()?;
    let now = now();
    Ok(found.map_or((0.0, 0.0), |(score, served, at)| (faded(score, at, now, life), faded(served, at, now, life))))
}

/// Forget a block's uses, its last copy here gone.
pub fn forget(db: &Db, id: i64) -> Result<()> {
    db.conn().prepare_cached("DELETE FROM uses WHERE block = ?1")?.execute([id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_fades_to_a_third_over_a_life() {
        let life = Duration::from_hours(24 * 7);
        let week = life.as_secs();
        assert!((faded(1.0, 0, 0, life) - 1.0).abs() < 1e-9);
        assert!((faded(1.0, 0, week, life) - (-1.0f64).exp()).abs() < 1e-9);
        assert!((faded(2.0, 100, week.saturating_add(100), life) / 2.0 - (-1.0f64).exp()).abs() < 1e-9);
    }

    #[test]
    fn leaves_read_are_used_once_a_gap_and_forgotten_with_their_copies() {
        use crate::block::Block;
        use crate::cid::{CidRef as _, CidVersion, Cidv1Spec, DAG_CBOR_CODEC};
        use crate::export::Fetch as _;
        use crate::multihash::MultihashFunc;
        let scratch = crate::testutil::Scratch::new("uses");
        let catalog = crate::store::Catalog::open_repo(scratch.path()).expect("open");
        let leaf = Block::hash(Cidv1Spec::default(), b"a leaf".as_slice().into());
        let data = crate::dagcbor::to_vec(&crate::model::Ipld::List(vec![crate::model::Ipld::Link(leaf.cid().clone().into())])).expect("encode");
        let structure = Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into());
        for block in [&leaf, &structure] {
            catalog.put_block(block, CidVersion::V1).expect("put");
        }
        let (leaf_cid, structure_cid) = (leaf.cid().clone().into(), structure.cid().clone().into());
        catalog.fetch(&leaf_cid).expect("read");
        catalog.fetch(&structure_cid).expect("read");
        assert!(catalog.use_value(leaf.cid().multihash()).expect("value").abs() < f64::EPSILON, "noted, not yet written");
        catalog.write_uses().expect("write");
        assert!((catalog.use_value(leaf.cid().multihash()).expect("value") - 1.0).abs() < 1e-3);
        assert!(catalog.use_value(structure.cid().multihash()).expect("value").abs() < f64::EPSILON, "structure isn't counted");
        // Another writer: what's noted waits for it, without waiting
        let other = rusqlite::Connection::open(scratch.path().join("blocks.db")).expect("open");
        other.execute_batch("BEGIN IMMEDIATE").expect("begin");
        catalog.fetch(&leaf_cid).expect("read");
        let started = std::time::Instant::now();
        catalog.write_uses().expect("write");
        assert!(started.elapsed() < Duration::from_secs(1), "a writer isn't waited for");
        other.execute_batch("COMMIT").expect("commit");
        catalog.write_uses().expect("write");
        assert!((catalog.use_value(leaf.cid().multihash()).expect("value") - 1.0).abs() < 1e-3, "read again at once, one use");
        let unread = Block::hash(Cidv1Spec::default(), b"a leaf never read".as_slice().into());
        catalog.put_block(&unread, CidVersion::V1).expect("put");
        let owned = |block: &Block| crate::multihash::Multihash::decode(&block.cid().multihash().to_bytes()).expect("multihash");
        assert_eq!(catalog.least_used(vec![owned(&leaf), owned(&unread)], 1).expect("order"), [owned(&unread)], "what's never used is looked at first");
        // Served to Amino's peers, by their credit, apart from what's used
        // here; each peer once a gap
        catalog.note_served(&leaf_cid, b"one peer", 0.5);
        catalog.note_served(&leaf_cid, b"one peer", 0.5);
        catalog.note_served(&leaf_cid, b"another", 0.25);
        catalog.write_uses().expect("write");
        let (here, served) = catalog.use_values(leaf.cid().multihash()).expect("values");
        assert!((here - 1.0).abs() < 1e-3 && (served - 0.75).abs() < 1e-3, "{here} here, {served} served");
        assert_eq!(catalog.drop_copies(leaf.cid().multihash()).expect("drop"), Some(6));
        let rows: i64 = catalog.db.conn().query_row("SELECT count(*) FROM uses", [], |row| row.get(0)).expect("count");
        assert_eq!(rows, 0, "uses go with the last copy");
    }
}
