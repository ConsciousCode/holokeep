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
//! Each serve also holds the block from collection a while, its *lease*:
//! till its asker's credit's worth of a `ttl` from then, if that's later
//! than it's held till already, never added to, so a burst of asking, or
//! a crowd of made-up peers, holds it no longer than one ask does. And
//! trim marks what it holds only for the public, `public`, so how much
//! that is can be summed (see the wiki's "Cooperation").
//!
//! Only leaves are counted as used here, being what trim may let go of:
//! structure stays wherever it's linked. What's served is counted of any
//! block, structure too, so a DAG the public asks for is leased whole. A
//! block's counts go with its last copy here; brought back, they start
//! again.
//!
//! Each row has a rank too, so trim can walk what's here from the least
//! used up: a count fading as `e^(−t/ttl)` orders the same at any time
//! as `ln(count) + at/ttl`, so the rank is that, written with the count,
//! and an index on it needs no rewriting as time goes by. What's never
//! been used has no row, and is less used than anything that has.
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
    -- What each block here has been used: how many times here (leaves
    -- only), and how much by Amino's peers, by their credit, each use
    -- fading over the ttl, as of when it was last used; till when what
    -- the public's asked holds it from collection, in seconds since the
    -- epoch; and whether trim last found it held only for the public.
    CREATE TABLE IF NOT EXISTS uses (
        block INTEGER PRIMARY KEY REFERENCES multihashes (id),
        score REAL NOT NULL,
        at INTEGER NOT NULL,
        served REAL NOT NULL DEFAULT 0,
        lease INTEGER NOT NULL DEFAULT 0,
        public INTEGER NOT NULL DEFAULT 0
    );";

/// Bring a table from before `served`, `lease`, `public` or `rank` up to
/// them. Ranks are first worked out by the default ttl, and by the one
/// in use as each block's used again.
pub fn migrate(db: &Db) -> Result<()> {
    let has = |column: &str| db.conn().prepare("SELECT 1 FROM pragma_table_info('uses') WHERE name = ?1")?.exists([column]);
    for (column, kind) in [("served", "REAL"), ("lease", "INTEGER"), ("public", "INTEGER")] {
        if !has(column)? {
            db.conn().execute_batch(&format!("ALTER TABLE uses ADD COLUMN {column} {kind} NOT NULL DEFAULT 0"))?;
        }
    }
    if !has("rank")? {
        db.conn().execute_batch("ALTER TABLE uses ADD COLUMN rank REAL NOT NULL DEFAULT 0")?;
        let rows: Vec<(i64, f64, f64, i64)> = db.conn()
            .prepare("SELECT block, score, served, at FROM uses")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut set = db.conn().prepare("UPDATE uses SET rank = ?2 WHERE block = ?1")?;
        for (block, score, served, at) in rows {
            set.execute(params![block, rank(score + served, at, crate::config::TTL)])?;
        }
    }
    db.conn().execute_batch("CREATE INDEX IF NOT EXISTS uses_rank ON uses (rank, block)")?;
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
    /// Till when it's leased, by the asks noted, in seconds since the
    /// epoch.
    lease: u64,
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
            Some((_, credit)) => {
                noted.served += credit;
                noted.lease = noted.lease.max(lease(super::now(), credit, self.life));
            },
        }
    }

    /// Whether what's noted has waited long enough to be written.
    pub fn due(&self) -> bool {
        self.since.is_some_and(|since| since.elapsed() >= FLUSH)
    }

    /// Write what's noted, if no one else is writing and `db` isn't in a
    /// transaction; else keep it for next time. If there's no next time
    /// (`last`, as the catalog's let go of), waiting for whatever's
    /// writing as any write does, or a command's reads would be lost
    /// whenever the node was writing as it ended.
    pub fn flush(&mut self, db: &Db, last: bool) -> Result<()> {
        let now = Instant::now();
        self.last.retain(|_, at| now.saturating_duration_since(*at) < GAP);
        if self.pending.is_empty() || !db.conn().is_autocommit() {
            return Ok(());
        }
        let conn = db.conn();
        let wait: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        if !last {
            conn.busy_timeout(Duration::ZERO)?;
        }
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

/// Till when an ask at `now`, by a peer with this credit, leases a block:
/// its credit's worth of a life.
fn lease(now: u64, credit: f64, life: Duration) -> u64 {
    now.saturating_add(life.mul_f64(credit.clamp(0.0, 1.0)).as_secs())
}

/// A count as of `at`, faded to `now`.
fn faded(score: f64, at: i64, now: u64, life: Duration) -> f64 {
    let gone = u64::try_from(at).map_or(0, |at| now.saturating_sub(at));
    let life = life.as_secs_f64().max(1.0);
    score * (-Duration::from_secs(gone).as_secs_f64() / life).exp()
}

/// Where a count as of `at` falls among others fading by the same
/// `life`, at any time: higher is more used.
fn rank(count: f64, at: i64, life: Duration) -> f64 {
    count.max(f64::MIN_POSITIVE).ln() + Duration::from_secs(u64::try_from(at).unwrap_or_default()).as_secs_f64() / life.as_secs_f64().max(1.0)
}

fn write(db: &Db, noted: &BTreeMap<Vec<u8>, Noted>, life: Duration, now: u64) -> Result<()> {
    let conn = db.conn();
    let at = i64::try_from(now).unwrap_or(i64::MAX);
    // A leaf, or anything served
    let mut find = conn.prepare_cached(&format!(
        "SELECT m.id, u.score, u.served, u.at, u.lease, f.name IN ({LEAF_FORMS}) FROM multihashes m
         JOIN blocks b ON b.block = m.id JOIN forms f ON f.id = b.form
         LEFT JOIN uses u ON u.block = m.id
         WHERE m.multihash = ?1 AND (f.name IN ({LEAF_FORMS}) OR ?2)
         ORDER BY f.name IN ({LEAF_FORMS}) DESC LIMIT 1"
    ))?;
    let mut put = conn.prepare_cached("INSERT INTO uses (block, score, served, at, lease, rank) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT (block) DO UPDATE SET score = excluded.score, served = excluded.served, at = excluded.at, lease = excluded.lease, rank = excluded.rank")?;
    for (key, noted) in noted {
        let row = find.query_row(params![key, noted.served > 0.0], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<f64>>(1)?, row.get::<_, Option<f64>>(2)?, row.get::<_, Option<i64>>(3)?, row.get::<_, Option<i64>>(4)?, row.get::<_, bool>(5)?))
        });
        let Some((id, score, served, was, leased, leaf)) = row.optional()? else {
            continue;
        };
        let was = was.unwrap_or(at);
        let score = faded(score.unwrap_or_default(), was, now, life) + if noted.here && leaf { 1.0 } else { 0.0 };
        let served = faded(served.unwrap_or_default(), was, now, life) + noted.served;
        let lease = u64::try_from(leased.unwrap_or_default()).unwrap_or_default().max(noted.lease);
        put.execute(params![id, score, served, at, i64::try_from(lease).unwrap_or(i64::MAX), rank(score + served, at, life)])?;
    }
    Ok(())
}

/// What a block's uses are worth now.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Values {
    /// Used here, `ℓ`.
    pub here: f64,
    /// Served to Amino's peers, by their credit.
    pub served: f64,
    /// Whether what the public's asked of it holds it still.
    pub leased: bool,
}

/// What a block's uses are worth now; nothing if it's had none.
pub fn values(db: &Db, id: i64, life: Duration) -> Result<Values> {
    let found: Option<(f64, f64, i64, i64)> = db.conn()
        .prepare_cached("SELECT score, served, at, lease FROM uses WHERE block = ?1")?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .optional()?;
    let now = now();
    Ok(found.map_or_else(Values::default, |(score, served, at, lease)| Values {
        here: faded(score, at, now, life),
        served: faded(served, at, now, life),
        leased: u64::try_from(lease).is_ok_and(|lease| lease > now),
    }))
}

/// Mark whether trim found a block held only for the public.
pub fn mark_public(db: &Db, id: i64, public: bool) -> Result<()> {
    db.conn().prepare_cached("UPDATE uses SET public = ?2 WHERE block = ?1 AND public != ?2")?.execute(params![id, public])?;
    Ok(())
}

/// The bytes held only for the public: what trim last marked so, while
/// its lease holds.
pub fn public_bytes(db: &Db) -> Result<u64> {
    let bytes: i64 = db.conn()
        .prepare_cached(
            "SELECT coalesce(sum(size), 0) FROM (SELECT max(h.size) AS size FROM uses u JOIN holdings h ON h.block = u.block
             WHERE u.public AND u.lease > ?1 GROUP BY u.block)",
        )?
        .query_row([i64::try_from(now()).unwrap_or(i64::MAX)], |row| row.get(0))?;
    Ok(u64::try_from(bytes).unwrap_or_default())
}

/// How far a walk from the least used up has come: through what's never
/// been used, by id, then what has, by rank.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Walk {
    /// Past this id, of what's never been used.
    Unused(i64),
    /// Past this rank and id, of what has; from the start, if none.
    Used(Option<(f64, i64)>),
}

impl Default for Walk {
    fn default() -> Self {
        Self::Unused(i64::MIN)
    }
}

/// The next `n` blocks here, at most, of a walk from the least used up,
/// moving it on.
///
/// Once it's been through them all it's back at the start, so the next
/// page starts there; a walk at the very end starts again at once, so a
/// page is empty only if nothing's here.
pub fn walk(db: &Db, walk: &mut Walk, n: usize) -> Result<Vec<(i64, Vec<u8>)>> {
    let from = *walk;
    let found = page(db, walk, n)?;
    if found.is_empty() && from != Walk::default() {
        return page(db, walk, n);
    }
    Ok(found)
}

fn page(db: &Db, walk: &mut Walk, n: usize) -> Result<Vec<(i64, Vec<u8>)>> {
    let limit = i64::try_from(n).unwrap_or(i64::MAX);
    let mut found: Vec<(i64, Vec<u8>)> = Vec::new();
    if let Walk::Unused(after) = *walk {
        found = db.conn()
            .prepare_cached(
                "SELECT DISTINCT b.block, m.multihash FROM blocks b JOIN multihashes m ON m.id = b.block
                 WHERE b.block > ?1 AND NOT EXISTS (SELECT 1 FROM uses u WHERE u.block = b.block) ORDER BY b.block LIMIT ?2",
            )?
            .query_map(params![after, limit], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        *walk = match found.last() {
            Some(&(id, _)) if found.len() >= n => Walk::Unused(id),
            _ => Walk::Used(None),
        };
    }
    if let Walk::Used(after) = *walk && found.len() < n {
        let (rank, block) = after.unwrap_or((f64::MIN, i64::MIN));
        let rows: Vec<(f64, i64, Vec<u8>)> = db.conn()
            .prepare_cached(
                "SELECT u.rank, u.block, m.multihash FROM uses u JOIN multihashes m ON m.id = u.block
                 WHERE (u.rank, u.block) > (?1, ?2) AND EXISTS (SELECT 1 FROM blocks b WHERE b.block = u.block)
                 ORDER BY u.rank, u.block LIMIT ?3",
            )?
            .query_map(params![rank, block, i64::try_from(n.saturating_sub(found.len())).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let wanted = n.saturating_sub(found.len());
        *walk = match rows.last() {
            Some(&(rank, block, _)) if rows.len() >= wanted => Walk::Used(Some((rank, block))),
            _ => Walk::default(),
        };
        found.extend(rows.into_iter().map(|(_, block, multihash)| (block, multihash)));
    }
    Ok(found)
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
    fn ranks_order_as_the_counts_faded_to_any_time() {
        let life = Duration::from_hours(24 * 7);
        let week = i64::try_from(life.as_secs()).expect("week");
        assert!((rank(1.0, week, life) - rank(1.0f64.exp(), 0, life)).abs() < 1e-9, "one use now is as many a life ago as e are");
        let (old, new) = ((5.0, 0), (1.0, week));
        for now in [week, week * 3, week * 10] {
            let now = u64::try_from(now).expect("now");
            let faded_first = faded(old.0, old.1, now, life) < faded(new.0, new.1, now, life);
            assert_eq!(faded_first, rank(old.0, old.1, life) < rank(new.0, new.1, life), "the same order at {now}");
        }
        assert!(rank(0.0, 0, life).is_finite(), "nothing used is still a rank");
    }

    #[test]
    fn whats_noted_is_written_as_the_catalog_goes_though_another_is_writing() {
        use crate::block::Block;
        use crate::cid::{CidRef as _, CidVersion, Cidv1Spec};
        use crate::export::Fetch as _;
        let scratch = crate::testutil::Scratch::new("uses-last");
        let catalog = crate::store::Catalog::open_repo(scratch.path()).expect("open");
        let leaf = Block::hash(Cidv1Spec::default(), b"read by a command".as_slice().into());
        catalog.put_block(&leaf, CidVersion::V1).expect("put");
        // A node writing as a command that read something ends
        let other = rusqlite::Connection::open(scratch.path().join("blocks.db")).expect("open");
        other.execute_batch("BEGIN IMMEDIATE").expect("begin");
        catalog.fetch(&leaf.cid().clone().into()).expect("read");
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            other.execute_batch("COMMIT").expect("commit");
        });
        drop(catalog);
        writer.join().expect("writer");
        let catalog = crate::store::Catalog::open_repo(scratch.path()).expect("reopen");
        assert!((catalog.use_value(leaf.cid().multihash()).expect("value") - 1.0).abs() < 1e-3, "the read is kept, not lost to the writer");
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
        let owned = |block: &Block| crate::store::owned(block.cid().multihash()).expect("multihash");
        assert_eq!(catalog.least_used(&mut Walk::default(), 10).expect("order"), [owned(&structure), owned(&unread), owned(&leaf)], "what's never used is looked at first, by when it came");
        // Served to Amino's peers, by their credit, apart from what's used
        // here; each peer once a gap
        catalog.note_served(&leaf_cid, b"one peer", 0.5);
        catalog.note_served(&leaf_cid, b"one peer", 0.5);
        catalog.note_served(&leaf_cid, b"another", 0.25);
        catalog.write_uses().expect("write");
        let Values { here, served, leased } = catalog.use_values(leaf.cid().multihash()).expect("values");
        assert!((here - 1.0).abs() < 1e-3 && (served - 0.75).abs() < 1e-3, "{here} here, {served} served");
        assert!(leased, "asked for, so held");
        let lease: i64 = catalog.db.conn().query_row("SELECT lease FROM uses", [], |row| row.get(0)).expect("lease");
        let half = i64::try_from(now().saturating_add(catalog.use_life().as_secs() / 2)).expect("now");
        assert!((lease - half).abs() <= 2, "the best asker's credit's worth of a life, not the sum: {lease} against {half}");
        // Structure's leased when served, though not used here
        catalog.note_served(&structure_cid, b"one peer", 0.5);
        catalog.write_uses().expect("write");
        assert!(catalog.leased(structure.cid().multihash()).expect("leased"));
        assert!(catalog.use_value(structure.cid().multihash()).expect("value").abs() < f64::EPSILON);
        // What's served counts with what's used in what trim looks at first
        let never = Block::hash(Cidv1Spec::default(), b"a leaf no one wants".as_slice().into());
        catalog.put_block(&never, CidVersion::V1).expect("put");
        catalog.note_served(&unread.cid().clone().into(), b"a stranger", 0.1);
        catalog.write_uses().expect("write");
        let mut walk = Walk::default();
        let paged: Vec<_> = (0..5).flat_map(|_| catalog.least_used(&mut walk, 1).expect("page")).collect();
        assert_eq!(paged, [owned(&never), owned(&unread), owned(&structure), owned(&leaf), owned(&never)], "what's asked for after what isn't, the least first, a page at a time and round again");
        let (mut short, mut whole) = (Walk::default(), Walk::default());
        assert_eq!(catalog.least_used(&mut short, 3).expect("page").len(), 3);
        assert_eq!(catalog.least_used(&mut short, 3).expect("page"), [owned(&leaf)], "the rest, then the start again");
        assert_eq!(catalog.least_used(&mut whole, 4).expect("page").len(), 4);
        assert_eq!(catalog.least_used(&mut short, 1).expect("page"), catalog.least_used(&mut whole, 1).expect("page"), "both start again");
        // Held only for the public, it's counted while its lease holds
        assert_eq!(catalog.public_bytes().expect("public"), 0);
        catalog.mark_public(leaf.cid().multihash(), true).expect("mark");
        assert_eq!(catalog.public_bytes().expect("public"), 6);
        catalog.db.conn().execute("UPDATE uses SET lease = 1", []).expect("lapse");
        assert_eq!(catalog.public_bytes().expect("public"), 0, "a lapsed lease holds nothing");
        assert!(!catalog.leased(leaf.cid().multihash()).expect("leased"));
        assert_eq!(catalog.drop_copies(leaf.cid().multihash()).expect("drop"), Some(6));
        let rows: i64 = catalog.db.conn().query_row("SELECT count(*) FROM uses", [], |row| row.get(0)).expect("count");
        assert_eq!(rows, 2, "uses go with the last copy: the structure's and the leaf a stranger asked for stay");
    }
}
