//! Collecting garbage: letting go of what nothing keeps, everywhere, after
//! a grace period: `/holokeep/condemn/1.0.0`.
//!
//! Collection is incremental, top down. A node condemns a block it holds
//! when nothing here references it: no structure links to it, and no keep
//! that counts targets it (tags don't keep what they tag, and a tomb's
//! link is the opposite of a reference). A claim is collected once it has
//! nothing left to say: it's retracted, or nothing it's about is left
//! (see `Catalog::can_collect`, and the wiki's "Collecting claims").
//!
//! Not knowing of a reference isn't there being none, so the node asks
//! every member whether it keeps what's condemned, by whether a keep or
//! anchor it knows of holds it. A member that keeps it pardons it, as does a
//! reference arriving here. A condemned block goes once
//!
//! - it's been condemned for the grace period (a week, as long as a
//!   sighting's believed), so what stops being kept stays a while,
//!   unlike `rm`;
//! - every member has said since that it doesn't keep it: a member away
//!   holds collection up until it's back, or is no longer a member;
//! - and nothing here references it still.
//!
//! What Amino's peers have asked for lately is held too, till its lease
//! lapses (see `store::uses`): a lease is as good as a reference, and a
//! block leased is pardoned. Space is weighed apart, by trim, which
//! holds what's only the public's within its share.
//!
//! What a block that went linked to may then have nothing referencing it.
//! It's condemned as of when what linked to it was, so it's due as soon
//! as members have answered for it: a DAG goes a level per round of
//! answers, a week after its root was condemned, however deep it is.
//!
//! Blocks condemned together are a batch, with one time and one answer
//! from each member, so bookkeeping grows with batches, not blocks.
//!
//! A keep added elsewhere after its member said it kept nothing races
//! collection, but a keep is only added by a node holding all of what it
//! keeps, so that copy survives and is replicated again. Condemned blocks
//! aren't audited, nor count as held to a member trimming, so a keeper's
//! copy isn't let go of on the strength of copies about to be collected.

use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use libp2p::{PeerId, StreamProtocol};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use crate::multihash::Multihash;
use crate::store::{Catalog, Db, Key};

use super::mesh::Result;

pub const PROTOCOL: StreamProtocol = StreamProtocol::new("/holokeep/condemn/1.0.0");

/// How long a block stays condemned before it may be let go of, unless
/// the node's set otherwise: as long as a sighting's believed in.
pub const GRACE: Duration = super::durability::TTL;

/// The most blocks in a batch, and so asked of in one request.
pub const BATCH: usize = 512;

/// The most blocks let go of between looks at how long it's taken.
pub const STEP: usize = 64;

/// How long letting go of what's due may hold the node.
///
/// It answers nothing else then, and a wave of it can be a hundred thousand
/// claims, so the rest waits for the next turn: long under what members
/// wait for a ping.
pub const TURN: Duration = Duration::from_millis(500);

/// A batch of condemned blocks, as this node knows it.
pub type BatchId = i64;

/// Blocks condemned, to ask a member whether it keeps them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Condemn {
    blocks: Vec<ByteBuf>,
}

/// Which of the blocks asked of the member keeps.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Verdict {
    kept: Vec<ByteBuf>,
}

impl Verdict {
    /// Say it's kept of whatever another verdict does too.
    pub fn join(&mut self, other: Self) {
        for key in other.kept {
            if !self.kept.contains(&key) {
                self.kept.push(key);
            }
        }
    }
}

/// What collecting did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Blocks newly condemned.
    pub condemned: usize,
    /// Blocks pardoned, being referenced after all.
    pub pardoned: usize,
    /// Blocks let go of.
    pub collected: usize,
    /// Bytes freed.
    pub freed: u64,
}

impl Report {
    pub const fn add(&mut self, other: &Self) {
        self.condemned = self.condemned.saturating_add(other.condemned);
        self.pardoned = self.pardoned.saturating_add(other.pardoned);
        self.collected = self.collected.saturating_add(other.collected);
        self.freed = self.freed.saturating_add(other.freed);
    }
}

fn now() -> i64 {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    i64::try_from(secs).unwrap_or(i64::MAX)
}

fn decode(bytes: &[u8]) -> Option<Multihash> {
    <Multihash>::decode(bytes).ok()
}

/// The blocks condemned here, in batches, each since when and which
/// members have said since that they don't keep its blocks.
pub struct Condemned {
    db: Db,
    grace: Duration,
}

impl Condemned {
    pub fn open(db: Db) -> Result<Self> {
        db.conn().execute_batch(
            "-- Condemnation by block, from before batches.
             DROP TABLE IF EXISTS condemned;
             DROP TABLE IF EXISTS condemn_acks;
             -- Blocks condemned together, and since when.
             CREATE TABLE IF NOT EXISTS condemn_batches (
                 id INTEGER PRIMARY KEY,
                 since INTEGER NOT NULL
             );
             -- Blocks this node knows of nothing referencing, by batch.
             CREATE TABLE IF NOT EXISTS condemned_blocks (
                 block INTEGER PRIMARY KEY REFERENCES multihashes (id),
                 batch INTEGER NOT NULL REFERENCES condemn_batches (id) ON DELETE CASCADE
             );
             CREATE INDEX IF NOT EXISTS condemned_blocks_batch ON condemned_blocks (batch);
             -- Members which have said they keep none of a batch's blocks.
             CREATE TABLE IF NOT EXISTS batch_acks (
                 batch INTEGER NOT NULL REFERENCES condemn_batches (id) ON DELETE CASCADE,
                 peer TEXT NOT NULL,
                 PRIMARY KEY (batch, peer)
             ) WITHOUT ROWID;",
        )?;
        Ok(Self { db, grace: GRACE })
    }

    /// Wait this long before letting go instead.
    #[must_use]
    pub const fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Condemn whichever of these blocks aren't already, in batches, as of
    /// `since` or now. Returns how many were newly condemned.
    pub fn condemn(&self, keys: &[Multihash], since: Option<i64>) -> Result<usize> {
        let since = since.unwrap_or_else(now);
        let mut condemned = 0usize;
        for chunk in keys.chunks(BATCH) {
            self.db.atomically(|| {
                let conn = self.db.conn();
                conn.prepare_cached("INSERT INTO condemn_batches (since) VALUES (?1)")?.execute([since])?;
                let batch = conn.last_insert_rowid();
                let mut added = 0usize;
                for key in chunk {
                    let id = self.db.intern(key.as_ref())?;
                    added = added.saturating_add(
                        conn.prepare_cached("INSERT OR IGNORE INTO condemned_blocks (block, batch) VALUES (?1, ?2)")?.execute([id, batch])?,
                    );
                }
                if added == 0 {
                    conn.prepare_cached("DELETE FROM condemn_batches WHERE id = ?1")?.execute([batch])?;
                }
                condemned = condemned.saturating_add(added);
                Ok::<_, crate::store::Error>(())
            })?;
        }
        Ok(condemned)
    }

    /// Pardon a block, returning whether it was condemned. A batch left
    /// empty goes too.
    pub fn pardon(&self, key: Key<'_>) -> Result<bool> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(false);
        };
        let conn = self.db.conn();
        let batch: Option<BatchId> = conn
            .prepare_cached("DELETE FROM condemned_blocks WHERE block = ?1 RETURNING batch")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        if let Some(batch) = batch {
            conn.prepare_cached("DELETE FROM condemn_batches WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM condemned_blocks WHERE batch = ?1)")?
                .execute([batch])?;
        }
        Ok(batch.is_some())
    }

    pub fn is_condemned(&self, key: Key<'_>) -> Result<bool> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(false);
        };
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM condemned_blocks WHERE block = ?1")?.exists([id])?)
    }

    /// When a block was condemned, if it is.
    pub fn since(&self, key: Key<'_>) -> Result<Option<i64>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(None);
        };
        Ok(self.db.conn()
            .prepare_cached("SELECT b.since FROM condemned_blocks c JOIN condemn_batches b ON b.id = c.batch WHERE c.block = ?1")?
            .query_row([id], |row| row.get(0))
            .optional()?)
    }

    fn blocks(&self, batch: BatchId) -> Result<Vec<Multihash>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT m.multihash FROM condemned_blocks c JOIN multihashes m ON m.id = c.block WHERE c.batch = ?1",
        )?;
        let rows = stmt.query_map([batch], |row| row.get::<_, Vec<u8>>(0))?;
        let mut keys = Vec::new();
        for row in rows {
            keys.extend(decode(&row?));
        }
        Ok(keys)
    }

    /// Batches a member's yet to answer for, oldest first, with their
    /// blocks.
    pub fn unasked(&self, peer: &PeerId, limit: usize) -> Result<Vec<(BatchId, Vec<Multihash>)>> {
        let batches: Vec<BatchId> = self.db.conn()
            .prepare_cached(
                "SELECT b.id FROM condemn_batches b
                 WHERE NOT EXISTS (SELECT 1 FROM batch_acks a WHERE a.batch = b.id AND a.peer = ?1)
                 ORDER BY b.since, b.id LIMIT ?2",
            )?
            .query_map(params![peer.to_string(), i64::try_from(limit).unwrap_or(i64::MAX)], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        batches.into_iter().map(|batch| Ok((batch, self.blocks(batch)?))).collect()
    }

    /// A member's answer for a batch: what it keeps is pardoned, and it's
    /// said it keeps none of the rest. Returns how many were pardoned.
    pub fn heard(&self, batch: BatchId, peer: &PeerId, verdict: &Verdict) -> Result<usize> {
        let mut pardoned = 0usize;
        for key in verdict.kept.iter().filter_map(|key| decode(key)) {
            pardoned = pardoned.saturating_add(usize::from(self.pardon(key.as_ref())?));
        }
        self.db.conn()
            .prepare_cached("INSERT OR IGNORE INTO batch_acks (batch, peer) SELECT id, ?2 FROM condemn_batches WHERE id = ?1")?
            .execute(params![batch, peer.to_string()])?;
        Ok(pardoned)
    }

    /// The first `most` batches past their grace which every member has
    /// answered for, with when they were condemned and their blocks.
    pub fn due(&self, members: &[PeerId], most: usize) -> Result<Vec<(i64, Vec<Multihash>)>> {
        let grace = i64::try_from(self.grace.as_secs()).unwrap_or(i64::MAX);
        let cutoff = now().saturating_sub(grace);
        let rows: Vec<(BatchId, i64, String)> = self.db.conn()
            .prepare_cached(
                "SELECT b.id, b.since, coalesce(group_concat(a.peer, ' '), '') FROM condemn_batches b
                 LEFT JOIN batch_acks a ON a.batch = b.id
                 WHERE b.since <= ?1 GROUP BY b.id ORDER BY b.since, b.id",
            )?
            .query_map([cutoff], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut due = Vec::new();
        for (batch, since, acks) in rows {
            if due.len() >= most {
                break;
            }
            let acked: Vec<PeerId> = acks.split(' ').filter_map(|peer| PeerId::from_str(peer).ok()).collect();
            if members.iter().all(|member| acked.contains(member)) {
                due.push((since, self.blocks(batch)?));
            }
        }
        Ok(due)
    }

    /// How many blocks are condemned.
    pub fn count(&self) -> Result<u64> {
        let n: i64 = self.db.conn().prepare_cached("SELECT count(*) FROM condemned_blocks")?.query_row([], |row| row.get(0))?;
        Ok(u64::try_from(n).unwrap_or_default())
    }
}

/// Whether nothing here references a block garbage collection could let
/// go of, nor holds it for Amino's peers who've asked for it lately (its
/// lease, see `store::uses`).
pub fn unreferenced(catalog: &Catalog, key: Key<'_>) -> Result<bool> {
    Ok(catalog.can_collect(key)? && !catalog.referenced(key)? && !catalog.leased(key)?)
}

/// Condemn what of these blocks nothing here references, as of `since` or
/// now, and pardon what's condemned but referenced now.
pub fn judge(catalog: &Catalog, condemned: &Condemned, keys: &[Multihash], since: Option<i64>) -> Result<Report> {
    let mut report = Report::default();
    let mut doomed = Vec::new();
    for key in keys {
        if unreferenced(catalog, key.as_ref())? {
            doomed.push(key.clone());
        } else {
            report.pardoned = report.pardoned.saturating_add(usize::from(condemned.pardon(key.as_ref())?));
        }
    }
    report.condemned = condemned.condemn(&doomed, since)?;
    Ok(report)
}

/// What a member asks of: whichever of the blocks a keep here reaches,
/// and whichever of the claims here has something left to say.
///
/// Claims are judged by the rules collection judges them by here (see
/// `Catalog::can_collect`). A tomb of a claim held here is so kept, and not
/// collected while the claim could still come back.
pub fn answer(catalog: &Catalog, condemn: &Condemn) -> Result<Verdict> {
    let mut kept = Vec::new();
    for key in &condemn.blocks {
        let Some(multihash) = decode(key) else {
            continue;
        };
        let keeps = if catalog.is_claim(multihash.as_ref())? { !unreferenced(catalog, multihash.as_ref())? } else { catalog.kept_for_acting(multihash.as_ref())? };
        if keeps {
            kept.push(key.clone());
        }
    }
    Ok(Verdict { kept })
}

/// The request asking a member of these blocks.
pub fn ask(keys: &[Multihash]) -> Condemn {
    Condemn { blocks: keys.iter().map(|key| ByteBuf::from(key.to_bytes())).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> Multihash {
        Multihash::try_wrap(0x12, &[n; 32]).expect("multihash")
    }

    #[test]
    fn what_the_public_asked_for_lately_is_held_till_its_lease_lapses() {
        use crate::block::Block;
        use crate::cid::{CidRef as _, CidVersion, Cidv1Spec};
        let scratch = crate::testutil::Scratch::new("collect-lease");
        let catalog = Catalog::open_repo(scratch.path()).expect("open");
        let leaf = Block::hash(Cidv1Spec::default(), b"fetched, kept by no one".as_slice().into());
        catalog.put_block(&leaf, CidVersion::V1).expect("put");
        let key = leaf.cid().multihash();
        assert!(unreferenced(&catalog, key).expect("judge"), "nothing keeps it");
        catalog.note_served(&leaf.cid().clone().into(), b"a peer", 0.1);
        catalog.write_uses().expect("write");
        assert!(!unreferenced(&catalog, key).expect("judge"), "leased, it's held");
        catalog.db().conn().execute("UPDATE uses SET lease = 1", []).expect("lapse");
        assert!(unreferenced(&catalog, key).expect("judge"), "lapsed, it goes as anything nothing keeps");
    }

    #[test]
    fn what_an_overlay_names_by_a_mark_is_held_till_committed() {
        use crate::block::Block;
        use crate::cid::{CidRef as _, CidVersion, Cidv1Spec};
        let scratch = crate::testutil::Scratch::new("collect-mark");
        let catalog = Catalog::open_repo(scratch.path()).expect("open");
        let leaf = Block::hash(Cidv1Spec::default(), b"moved in from another anchor".as_slice().into());
        catalog.put_block(&leaf, CidVersion::V1).expect("put");
        let key = leaf.cid().multihash();
        assert!(unreferenced(&catalog, key).expect("judge"), "nothing keeps it");
        let anchor = catalog.new_anchor().expect("anchor");
        let path = std::path::Path::new("moved");
        catalog.set_overlay_mark(&anchor, path, &Some((leaf.cid().clone().into(), 30))).expect("mark");
        assert!(!unreferenced(&catalog, key).expect("judge"), "named by a mark, it's held");
        catalog.set_overlay_mark(&anchor, path, &None).expect("gone");
        assert!(unreferenced(&catalog, key).expect("judge"), "a mark that it's gone holds nothing");
    }

    #[test]
    fn a_member_keeps_a_tomb_while_it_holds_what_the_tomb_retracts() {
        use crate::block::Block;
        use crate::cid::{CidRef as _, CidVersion, Cidv1Spec};
        let catalog = Catalog::standard(Db::memory().expect("db")).expect("catalog");
        let kept = Block::hash(Cidv1Spec::default(), b"kept a while".as_slice().into());
        catalog.put_block(&kept, CidVersion::V1).expect("put");
        let target: crate::model::Link = kept.cid().clone().into();
        let keep = crate::store::owned(catalog.keep(&target).expect("keep").multihash()).expect("key");
        let tomb = crate::store::owned(catalog.unkeep(&target).expect("unkeep")[0].multihash()).expect("key");
        let verdict = answer(&catalog, &ask(&[tomb.clone(), keep])).expect("answer");
        assert_eq!(verdict.kept, [ByteBuf::from(tomb.to_bytes())], "the keep it retracts is here still, and is itself retracted");
    }

    #[test]
    fn batches_are_due_once_past_grace_and_every_member_has_answered() {
        let db = Db::memory().expect("db");
        let (a, b) = (PeerId::random(), PeerId::random());
        let condemned = Condemned::open(db.clone()).expect("open").with_grace(Duration::ZERO);
        assert_eq!(condemned.condemn(&[key(1), key(2)], None).expect("condemn"), 2);
        assert_eq!(condemned.condemn(&[key(1)], None).expect("condemn"), 0, "once");
        let asked = condemned.unasked(&a, 10).expect("unasked");
        assert_eq!(asked.len(), 1, "one batch");
        let batch = asked[0].0;

        condemned.heard(batch, &a, &Verdict::default()).expect("heard");
        assert!(condemned.unasked(&a, 10).expect("unasked").is_empty());
        assert!(condemned.due(&[a, b], usize::MAX).expect("due").is_empty(), "b's yet to answer");
        let verdict = Verdict { kept: vec![ByteBuf::from(key(2).to_bytes())] };
        assert_eq!(condemned.heard(batch, &b, &verdict).expect("heard"), 1);
        let due: Vec<Vec<Multihash>> = condemned.due(&[a, b], usize::MAX).expect("due").into_iter().map(|(_, keys)| keys).collect();
        assert_eq!(due, [vec![key(1)]], "b keeps 2, which is pardoned");
        assert!(!condemned.is_condemned(key(2).as_ref()).expect("condemned"));

        // Condemned again, it's a new batch, asked of afresh
        condemned.condemn(&[key(2)], Some(0)).expect("condemn");
        let asked: Vec<Vec<Multihash>> = condemned.unasked(&a, 10).expect("unasked").into_iter().map(|(_, keys)| keys).collect();
        assert_eq!(asked, [vec![key(2)]]);

        // Pardoning a batch's last block lets the batch go
        condemned.pardon(key(1).as_ref()).expect("pardon");
        condemned.pardon(key(2).as_ref()).expect("pardon");
        assert_eq!(condemned.count().expect("count"), 0);
        assert!(condemned.unasked(&a, 10).expect("unasked").is_empty());

        // And nothing's due before its grace is up
        let patient = Condemned::open(db).expect("open");
        patient.condemn(&[key(3)], None).expect("condemn");
        assert!(patient.due(&[], usize::MAX).expect("due").is_empty());
    }
}
