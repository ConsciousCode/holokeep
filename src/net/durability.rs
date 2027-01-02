//! Keeping blocks durable across the mesh: adverts, sightings and
//! recruiting.
//!
//! A node audits what it holds: each block's tolerance, how many risks
//! would have to fail to lose every copy, counting its own volumes' copies
//! and the copies it has *sighted* on other nodes. A block short of the
//! tolerance asked for is advertised to every connected member, with the
//! copies this node holds. Each member answers with the copies it holds
//! of those, which corrects what's sighted, and with its *offer*: what the
//! volume it would keep a block on risks, and how much space is free
//! there.
//!
//! What's still short is sent to a target chosen by rendezvous hashing:
//! of the members whose copy would raise the block's tolerance most, the
//! one whose hash with the block, weighted by its free space, is highest.
//! The same hashing over the holders (unweighted) says which holder does
//! this, so when several hold a block only one advertises it; the others
//! leave it to that one while they believe it holds a copy. A target which
//! doesn't keep what it's sent is passed over for the next.
//!
//! Sightings are kept beside the catalog, never in its `blocks`, which is
//! the truth about this node's own volumes: only for blocks this node
//! holds, and only for so long, by its own clock. One which expires lowers
//! a block's tolerance, so it's advertised again, and the holders' answers
//! sight their copies again or a new one is made: audit and repair are the
//! same loop.
//!
//! Every member answers, so in a small mesh adverts go straight to each;
//! gossip is for when the mesh isn't fully connected.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use libp2p::request_response::OutboundRequestId;
use libp2p::{PeerId, StreamProtocol};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use sha2::Digest as _;

use crate::balance::{self, Counts, Scales, Worth};
use crate::block::{Block, IDENTITY};
use crate::cid::{BaseCid, Cid, CidRef};
use crate::model::Link;
use crate::multihash::Multihash;
use crate::store::uses::Walk;
use crate::store::{BlockIndex, Catalog, Db, Key, Offer, Placed, Replica, Upload, Uploaded};

use super::mesh::Result;

pub const ADVERTS: StreamProtocol = StreamProtocol::new("/holokeep/adverts/1.0.0");
pub const PUSH: StreamProtocol = StreamProtocol::new("/holokeep/push/1.0.0");

/// The most blocks in one advert.
pub(crate) const ADVERT_BATCH: usize = 512;

/// About the most block data in one push, which always carries at least
/// one block.
const BUDGET: usize = 4 << 20;

/// How long a copy sighted on another node is believed in.
pub const TTL: Duration = crate::config::TTL;

/// Blocks a holder believes short, each with the copies it holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Advert {
    blocks: Vec<(ByteBuf, Vec<Replica>)>,
    /// Whose blocks these are, as `Want`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<ByteBuf>,
    /// Whether the holder knows of nothing that keeps these, and asks to be
    /// noticed of what links to them (see `structure`). Older builds answer
    /// as they would any advert.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unplaced: bool,
    /// What's said of each block here (see `structure::said_of`), so a
    /// holder which has heard otherwise says so. Left out by older builds,
    /// and when not asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    said: Vec<ByteBuf>,
}

super::hosts::for_user!(Advert);

impl Advert {
    /// An advert naming these blocks, each with the copies held here: to
    /// ask who holds them, as answering one does nothing else.
    pub(crate) const fn naming(blocks: Vec<(ByteBuf, Vec<Replica>)>) -> Self {
        Self { blocks, user: None, unplaced: false, said: Vec::new() }
    }

    /// An advert of blocks held here that nothing known here keeps, asking
    /// what links to them.
    pub(crate) const fn unplaced(blocks: Vec<(ByteBuf, Vec<Replica>)>) -> Self {
        Self { blocks, user: None, unplaced: true, said: Vec::new() }
    }

    /// An advert of blocks held here with what's said of each, asking
    /// holders which have heard otherwise. None if none of them's held.
    pub(crate) fn said(catalog: &Catalog, keys: &[Multihash]) -> Result<Option<Self>> {
        let mut advert = Self::default();
        for key in keys {
            if key.code() != IDENTITY && catalog.has(key.as_ref())? && catalog.visible(key.as_ref())? {
                advert.blocks.push((ByteBuf::from(key.to_bytes()), catalog.replicas(key.as_ref())?));
                advert.said.push(super::structure::said_of(catalog, key.as_ref())?);
            }
        }
        Ok((!advert.blocks.is_empty()).then_some(advert))
    }

    /// Whether it asks what links to what it names.
    pub(crate) const fn is_unplaced(&self) -> bool {
        self.unplaced
    }

    /// Whether it asks who's heard otherwise of what it names.
    pub(crate) const fn is_comparing(&self) -> bool {
        !self.said.is_empty()
    }

    /// The multihashes it names.
    pub(crate) fn keys(&self) -> Vec<Vec<u8>> {
        self.blocks.iter().map(|(key, _)| key.to_vec()).collect()
    }
}

/// An answer to an advert: the copies this node holds of the blocks, and
/// where it would keep one it's sent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Haves {
    held: Vec<(ByteBuf, Vec<Replica>)>,
    offer: Option<Offer>,
    /// Which of them this node's heard otherwise of than the advertiser
    /// (see `Advert::said`): each notices the other of the claims on them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    otherwise: Vec<ByteBuf>,
}

impl Haves {
    /// Where the member would keep a block, and how full it is.
    pub const fn offer(&self) -> Option<&Offer> {
        self.offer.as_ref()
    }

    /// Which blocks it's heard otherwise of, by multihash.
    pub(crate) fn otherwise(&self) -> Vec<Vec<u8>> {
        self.otherwise.iter().map(|key| key.to_vec()).collect()
    }

    /// The copies it holds, of each block it holds.
    pub(crate) fn into_held(self) -> Vec<(ByteBuf, Vec<Replica>)> {
        self.held
    }
}

/// Blocks sent to be kept, as (CID, bytes), and the copies the sender
/// holds of each, so the receiver knows of them without asking.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Push {
    blocks: Vec<(ByteBuf, ByteBuf)>,
    #[serde(default)]
    copies: Vec<Vec<Replica>>,
    /// Whose blocks these are, as `Want`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<ByteBuf>,
    /// Whether it's from a machine that doesn't host the user, of what's
    /// shared with them: claims alone, which aren't copies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    guest: bool,
}

super::hosts::for_user!(Push);

impl Push {
    /// As pushed to a machine hosting a guest: what's shared with them,
    /// whose copies here are no concern of theirs.
    #[must_use]
    pub fn guest(mut self) -> Self {
        self.copies.clear();
        self.guest = true;
        self
    }

    pub const fn is_guest(&self) -> bool {
        self.guest
    }

    /// Pushes of these blocks, each about a few megabytes at most, with
    /// the copies held here.
    pub fn batches(catalog: &Catalog, blocks: impl IntoIterator<Item = Block>) -> Result<Vec<Self>> {
        let mut pushes = Vec::new();
        let (mut push, mut size) = (Self::default(), 0usize);
        for block in blocks {
            if !push.blocks.is_empty() && size.saturating_add(block.data().len()) > BUDGET {
                pushes.push(std::mem::take(&mut push));
                size = 0;
            }
            size = size.saturating_add(block.data().len());
            push.add(catalog, &block)?;
        }
        if !push.blocks.is_empty() {
            pushes.push(push);
        }
        Ok(pushes)
    }

    /// Pushes of these blocks, each about a few megabytes at most, from a
    /// thin client, which holds no copies.
    pub fn bare(blocks: impl IntoIterator<Item = Block>) -> Vec<Self> {
        let mut pushes = Vec::new();
        let (mut push, mut size) = (Self::default(), 0usize);
        for block in blocks {
            if !push.blocks.is_empty() && size.saturating_add(block.data().len()) > BUDGET {
                pushes.push(std::mem::take(&mut push));
                size = 0;
            }
            size = size.saturating_add(block.data().len());
            push.blocks.push((ByteBuf::from(block.cid().to_bytes()), ByteBuf::from(block.data().to_vec())));
        }
        if !push.blocks.is_empty() {
            pushes.push(push);
        }
        pushes
    }

    /// The bytes of the blocks it carries.
    pub fn size(&self) -> u64 {
        u64::try_from(self.blocks.iter().fold(0usize, |size, (_, data)| size.saturating_add(data.len()))).unwrap_or(u64::MAX)
    }

    /// The bytes of the blocks it carries that need room where they're
    /// kept: not claims, which are small and say what links to what's
    /// held, so a node takes them in however full it is (a best effort to
    /// know every backreference to what it holds), nor identity blocks,
    /// which are their CIDs.
    pub fn room_needed(&self) -> u64 {
        let needs = |(cid, data): &&(ByteBuf, ByteBuf)| {
            Link::decode(cid).is_ok_and(|link| link.hashcode() != IDENTITY && !(link.codec() == crate::cid::DAG_CBOR_CODEC && crate::claim::Claim::parse(data).is_some()))
        };
        u64::try_from(self.blocks.iter().filter(needs).fold(0usize, |size, (_, data)| size.saturating_add(data.len()))).unwrap_or(u64::MAX)
    }

    /// How many blocks it carries.
    pub const fn len(&self) -> usize {
        self.blocks.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    fn add(&mut self, catalog: &Catalog, block: &Block) -> Result<()> {
        self.copies.push(catalog.replicas(block.cid().multihash())?);
        self.blocks.push((ByteBuf::from(block.cid().to_bytes()), ByteBuf::from(block.data().to_vec())));
        Ok(())
    }
}

/// The blocks of a push which were kept, and the copies of each now.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Kept {
    kept: Vec<(ByteBuf, Vec<Replica>)>,
}

impl Kept {
    /// The multihashes of what was kept.
    pub fn keys(&self) -> Vec<Vec<u8>> {
        self.kept.iter().map(|(key, _)| key.to_vec()).collect()
    }

    /// What was kept, by multihash, and the copies of each now.
    pub fn copies(&self) -> impl Iterator<Item = (&[u8], &[Replica])> {
        self.kept.iter().map(|(key, replicas)| (key.as_slice(), replicas.as_slice()))
    }

    pub const fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// Note the copies a member kept of what was pushed to it outside an
    /// audit, of what this node holds.
    pub fn sight(&self, catalog: &Catalog, sightings: &Sightings, peer: &PeerId) -> Result<()> {
        for (key, replicas) in &self.kept {
            let Ok(key) = decode(key) else {
                continue;
            };
            if key.code() != IDENTITY && catalog.has(key.as_ref())? {
                for replica in replicas {
                    sightings.see(key.as_ref(), peer, replica)?;
                }
            }
        }
        Ok(())
    }
}

fn decode(key: &[u8]) -> std::result::Result<Multihash, crate::multihash::DecodeError> {
    Multihash::decode(key)
}

fn now() -> i64 {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    i64::try_from(secs).unwrap_or(i64::MAX)
}

/// Copies of blocks this node holds, sighted on other nodes.
///
/// A sighting expires after a while, unless the peer's been connected
/// since it was made: a member lets the others know what it lets go of,
/// so while it stays connected nothing it said it held has gone unsaid.
/// Expiry is for what a disconnection hides.
pub struct Sightings {
    db: Db,
    ttl: Duration,
    /// Peers connected, and since when.
    live: std::cell::RefCell<HashMap<PeerId, i64>>,
    /// Peers whose copies don't count, as they're no members: clients.
    uncounted: std::cell::RefCell<std::collections::HashSet<PeerId>>,
    /// Blocks held here newly sighted elsewhere, by multihash, so perhaps
    /// spare here now: for the trickle's next trim (`spare`).
    spare: std::cell::RefCell<std::collections::BTreeSet<Vec<u8>>>,
    /// When `expire` last finished, and how long it took.
    expired: std::cell::Cell<Option<(Instant, Duration)>>,
}

impl Sightings {
    pub fn open(db: Db) -> Result<Self> {
        db.conn().execute_batch(
            "-- Copies of blocks this node holds, as other nodes have said they
             -- hold them, by volume label: believed in for a while after.
             CREATE TABLE IF NOT EXISTS sightings (
                 block INTEGER NOT NULL REFERENCES multihashes (id),
                 label BLOB NOT NULL,
                 peer TEXT NOT NULL,
                 risks TEXT NOT NULL,
                 seen INTEGER NOT NULL,
                 PRIMARY KEY (block, label)
             ) WITHOUT ROWID;
             -- What a member that's leaving held
             CREATE INDEX IF NOT EXISTS sightings_peer ON sightings (peer);
             -- Whether another holds copies on a volume, asked by each trim
             CREATE INDEX IF NOT EXISTS sightings_label ON sightings (label);
             -- Which are past their time, asked by each `expire`, which read
             -- every sighting to find them
             CREATE INDEX IF NOT EXISTS sightings_seen ON sightings (seen);
             -- Blocks held here that a copy elsewhere has stopped counting
             -- for, as a member let go of it, left, or has been away past
             -- its sightings' time: for the trickle to audit
             CREATE TABLE IF NOT EXISTS suspects (
                 block INTEGER PRIMARY KEY REFERENCES multihashes (id) ON DELETE CASCADE
             );
             -- Where audits are up to.
             CREATE TABLE IF NOT EXISTS audit_state (
                 name TEXT PRIMARY KEY,
                 value INTEGER NOT NULL
             );",
        )?;
        // A block's sightings go with its last copy here, as it goes, not
        // found by an `expire` reading every sighting for those whose block
        // isn't held, as it did: half a second each time on miny, holding
        // the database. Made once there are blocks to go
        if db.conn().prepare_cached("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'blocks'")?.exists([])? {
            db.conn().execute_batch(
                "CREATE TRIGGER IF NOT EXISTS sightings_unheld AFTER DELETE ON blocks
                 WHEN NOT EXISTS (SELECT 1 FROM blocks WHERE block = OLD.block) BEGIN
                     DELETE FROM sightings WHERE block = OLD.block;
                 END;",
            )?;
        }
        Ok(Self { db, ttl: TTL, live: std::cell::RefCell::default(), uncounted: std::cell::RefCell::default(), spare: std::cell::RefCell::default(), expired: std::cell::Cell::default() })
    }

    /// Believe in sightings for this long instead.
    #[must_use]
    pub const fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// How long sightings are believed in.
    pub const fn ttl(&self) -> Duration {
        self.ttl
    }

    fn cutoff(&self) -> i64 {
        now().saturating_sub(i64::try_from(self.ttl.as_secs()).unwrap_or(i64::MAX))
    }

    /// A peer's connected, as of now.
    pub fn connected(&self, peer: PeerId) {
        self.live.borrow_mut().entry(peer).or_insert_with(now);
    }

    pub fn disconnected(&self, peer: &PeerId) {
        self.live.borrow_mut().remove(peer);
    }

    /// Whether a sighting is still believed in: recent enough, or vouched
    /// for by the peer's having stayed connected since.
    fn believed(&self, peer: &PeerId, seen: i64, cutoff: i64) -> bool {
        seen >= cutoff || self.live.borrow().get(peer).is_some_and(|&since| since <= seen)
    }

    /// Count no copies these peers hold, whatever they say: clients, whose
    /// copies are a cache, not the mesh's.
    pub fn uncount(&self, peers: std::collections::HashSet<PeerId>) -> Result<()> {
        for peer in &peers {
            self.forget_peer(peer)?;
        }
        *self.uncounted.borrow_mut() = peers;
        Ok(())
    }

    /// Note that a peer holds a copy of a block, if its copies count and
    /// the block's held here, as sightings are only of what's held.
    pub fn see(&self, key: Key<'_>, peer: &PeerId, replica: &Replica) -> Result<()> {
        if self.uncounted.borrow().contains(peer) {
            return Ok(());
        }
        let block = self.db.intern(key)?;
        let conn = self.db.conn();
        let (peer, risks) = (peer.to_string(), replica.risks.join("\n"));
        // Nearly always it's seen as it was, only later: then nothing but
        // when is written, not its place in each index too
        if conn
            .prepare_cached("UPDATE sightings SET seen = ?5 WHERE block = ?1 AND label = ?2 AND peer = ?3 AND risks = ?4")?
            .execute(params![block, replica.label, peer, risks, now()])? > 0
        {
            return Ok(());
        }
        let (held, new_here) = conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM blocks WHERE block = ?1), NOT EXISTS (SELECT 1 FROM sightings WHERE block = ?1 AND label = ?2)")?
            .query_row(params![block, replica.label], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)))?;
        if !held {
            return Ok(());
        }
        conn.prepare_cached("INSERT OR REPLACE INTO sightings (block, label, peer, risks, seen) VALUES (?1, ?2, ?3, ?4, ?5)")?
            .execute(params![block, replica.label, peer, risks, now()])?;
        let mut spare = self.spare.borrow_mut();
        if new_here && spare.len() < SPARE {
            spare.insert(key.to_bytes());
        }
        Ok(())
    }

    /// Note what a member says of each of these blocks: the copies it has,
    /// or that it has none, where that's known. All are written as one,
    /// as each by itself would wait its turn to write.
    fn note<'a>(&self, peer: &PeerId, said: impl IntoIterator<Item = (&'a [u8], Option<&'a [Replica]>)>) -> Result<()> {
        self.db.atomically(|| {
            for (key, replicas) in said {
                let Ok(multihash) = decode(key) else {
                    continue;
                };
                match replicas {
                    Some(replicas) => replicas.iter().try_for_each(|replica| self.see(multihash.as_ref(), peer, replica))?,
                    None => self.unsee(multihash.as_ref(), peer)?,
                }
            }
            Ok(())
        })
    }

    /// How many blocks wait in the queue `spare` takes from.
    #[cfg(test)]
    pub fn spare_waiting(&self) -> usize {
        self.spare.borrow().len()
    }

    /// Up to `n` blocks held here that a member's newly taken a copy of,
    /// so perhaps spare here now, taken from the queue. It's kept in
    /// memory and bounded: what a restart or a flood loses, the walk
    /// comes round to.
    pub fn spare(&self, n: usize) -> Vec<Multihash> {
        let mut spare = self.spare.borrow_mut();
        let taken: Vec<Vec<u8>> = spare.iter().take(n).cloned().collect();
        for bytes in &taken {
            spare.remove(bytes);
        }
        taken.iter().filter_map(|bytes| decode(bytes).ok()).collect()
    }

    /// Forget every sighting of a block: this node no longer holds it.
    pub fn forget(&self, key: Key<'_>) -> Result<()> {
        if let Some(block) = self.db.lookup(key)? {
            self.db.conn().prepare_cached("DELETE FROM sightings WHERE block = ?1")?.execute([block])?;
        }
        Ok(())
    }

    /// Forget every copy a peer was believed to have: it's no member now.
    /// What it held is suspect.
    pub fn forget_peer(&self, peer: &PeerId) -> Result<()> {
        let conn = self.db.conn();
        conn.prepare_cached("INSERT OR IGNORE INTO suspects (block) SELECT block FROM sightings WHERE peer = ?1")?.execute([peer.to_string()])?;
        conn.prepare_cached("DELETE FROM sightings WHERE peer = ?1")?.execute([peer.to_string()])?;
        Ok(())
    }

    /// Note a block held here as suspect: a copy elsewhere may have
    /// stopped counting.
    pub fn suspect(&self, key: Key<'_>) -> Result<()> {
        let block = self.db.intern(key)?;
        self.db.conn().prepare_cached("INSERT OR IGNORE INTO suspects (block) VALUES (?1)")?.execute([block])?;
        Ok(())
    }

    /// Up to `n` of the suspects, and whether there are more. They stay
    /// suspect till `cleared`, once an audit of them has started.
    pub fn suspects(&self, n: usize) -> Result<(Vec<Multihash>, bool)> {
        let limit = i64::try_from(n.saturating_add(1)).unwrap_or(i64::MAX);
        let found: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached("SELECT m.multihash FROM suspects s JOIN multihashes m ON m.id = s.block ORDER BY s.block LIMIT ?1")?
            .query_map([limit], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let more = found.len() > n;
        Ok((found.iter().take(n).filter_map(|bytes| decode(bytes).ok()).collect(), more))
    }

    /// These are suspect no longer: an audit is seeing to them.
    pub fn cleared(&self, keys: &[Multihash]) -> Result<()> {
        let mut delete = self.db.conn().prepare_cached("DELETE FROM suspects WHERE block = (SELECT id FROM multihashes WHERE multihash = ?1)")?;
        for key in keys {
            delete.execute([key.to_bytes()])?;
        }
        Ok(())
    }

    /// Forget a peer's copies of a block: it says it holds none.
    pub fn unsee(&self, key: Key<'_>, peer: &PeerId) -> Result<()> {
        let Some(block) = self.db.lookup(key)? else {
            return Ok(());
        };
        self.db.conn().prepare_cached("DELETE FROM sightings WHERE block = ?1 AND peer = ?2")?.execute(params![block, peer.to_string()])?;
        Ok(())
    }

    /// Whether any copy of a block still believed in is past half its
    /// time: due to be sighted again before it's forgotten.
    pub fn stale(&self, key: Key<'_>) -> Result<bool> {
        let Some(block) = self.db.lookup(key)? else {
            return Ok(false);
        };
        let half = i64::try_from(self.ttl.as_secs() / 2).unwrap_or(i64::MAX);
        let due = now().saturating_sub(half);
        let cutoff = self.cutoff();
        let mut stmt = self.db.conn().prepare_cached("SELECT peer, seen FROM sightings WHERE block = ?1 AND seen < ?2")?;
        let rows = stmt.query_map(params![block, due], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
        for row in rows {
            let (peer, seen) = row?;
            let vouched = PeerId::from_str(&peer).is_ok_and(|peer| self.live.borrow().get(&peer).is_some_and(|&since| since <= seen));
            if seen >= cutoff && !vouched {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn cursor(&self, name: &str) -> Result<i64> {
        Ok(self.db.conn()
            .prepare_cached("SELECT value FROM audit_state WHERE name = ?1")?
            .query_row([name], |row| row.get(0))
            .optional()?
            .unwrap_or_default())
    }

    fn set_cursor(&self, name: &str, cursor: i64) -> Result<()> {
        self.db.conn().prepare_cached("INSERT OR REPLACE INTO audit_state (name, value) VALUES (?1, ?2)")?.execute(params![name, cursor])?;
        Ok(())
    }

    /// Where the trickle's read up to of what's arrived.
    pub fn fresh_cursor(&self) -> Result<i64> {
        self.cursor("fresh")
    }

    pub fn set_fresh_cursor(&self, cursor: i64) -> Result<()> {
        self.set_cursor("fresh", cursor)
    }

    /// Where carrying what other devices said late has come to, by the
    /// row of the last sign looked at (`Catalog::carry_late`).
    pub fn carried(&self) -> Result<i64> {
        self.cursor("carried")
    }

    pub fn set_carried(&self, cursor: i64) -> Result<()> {
        self.set_cursor("carried", cursor)
    }

    /// Where comparing what's said of what's here has come to.
    pub fn compared(&self) -> Result<i64> {
        self.cursor("compared")
    }

    pub fn set_compared(&self, cursor: i64) -> Result<()> {
        self.set_cursor("compared", cursor)
    }

    /// How far the trickle's walk from the least used up has come
    /// (`store::uses::Walk`), kept so a restart carries on rather than
    /// going back to the least used and never reaching the rest.
    pub fn walk(&self) -> Result<Walk> {
        let value = |name: &str| -> Result<Option<i64>> {
            Ok(self.db.conn().prepare_cached("SELECT value FROM audit_state WHERE name = ?1")?.query_row([name], |row| row.get(0)).optional()?)
        };
        let (phase, block, rank) = (value("walk")?, value("walk_block")?.unwrap_or(i64::MIN), value("walk_rank")?.unwrap_or_default());
        let rank = f64::from_bits(u64::from_ne_bytes(rank.to_ne_bytes()));
        Ok(match phase {
            Some(1) => Walk::Used(None),
            Some(2) => Walk::Used(Some((rank, block))),
            _ => Walk::Unused(block),
        })
    }

    pub fn set_walk(&self, walk: Walk) -> Result<()> {
        let (phase, block, rank) = match walk {
            Walk::Unused(block) => (0, block, 0.0),
            Walk::Used(None) => (1, i64::MIN, 0.0),
            Walk::Used(Some((rank, block))) => (2, block, rank),
        };
        let rank = i64::from_ne_bytes(f64::to_bits(rank).to_ne_bytes());
        let mut put = self.db.conn().prepare_cached("INSERT OR REPLACE INTO audit_state (name, value) VALUES (?1, ?2)")?;
        for (name, value) in [("walk", phase), ("walk_block", block), ("walk_rank", rank)] {
            put.execute(rusqlite::params![name, value])?;
        }
        Ok(())
    }

    /// The copies of a block still believed in, and who holds each.
    pub fn of(&self, key: Key<'_>) -> Result<Vec<(PeerId, Replica)>> {
        Ok(self.sighted(key)?.into_iter().map(|(peer, replica, _)| (peer, replica)).collect())
    }

    /// Whether a sighting made then is fresh: within half its time, or
    /// vouched for by the peer's having stayed connected since, as it
    /// would have said if it had let go of the copy.
    pub fn fresh(&self, peer: &PeerId, seen: i64) -> bool {
        let half = i64::try_from(self.ttl.as_secs() / 2).unwrap_or(i64::MAX);
        seen >= now().saturating_sub(half) || self.live.borrow().get(peer).is_some_and(|&since| since <= seen)
    }

    /// The copies of a block still believed in, who holds each, and when
    /// it was seen.
    pub fn sighted(&self, key: Key<'_>) -> Result<Vec<(PeerId, Replica, i64)>> {
        let Some(block) = self.db.lookup(key)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.db.conn().prepare_cached("SELECT peer, label, risks, seen FROM sightings WHERE block = ?1 ORDER BY label")?;
        let rows = stmt.query_map([block], |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?)))?;
        let cutoff = self.cutoff();
        let mut sighted = Vec::new();
        for row in rows {
            let (peer, label, risks, seen) = row?;
            if let Ok(peer) = PeerId::from_str(&peer)
                && self.believed(&peer, seen, cutoff)
            {
                sighted.push((peer, Replica { label, risks: risks.split('\n').filter(|risk| !risk.is_empty()).map(str::to_owned).collect() }, seen));
            }
        }
        Ok(sighted)
    }

    /// `expire`, if it's been a while for how long that takes, which grows
    /// with what's sighted, so it's a small share of the time however much
    /// that is. Nothing hangs on when: what's read is only what's believed
    /// in still. None if it isn't due.
    pub fn expire_in_turn(&self) -> Result<Option<usize>> {
        if self.expired.get().is_some_and(|(at, took)| at.elapsed() < took.saturating_mul(EXPIRING)) {
            return Ok(None);
        }
        self.expire().map(Some)
    }

    /// Forget sightings no longer believed in: those of blocks this node
    /// no longer holds went as the blocks did. Returns how many. A block held here whose
    /// copy elsewhere is forgotten so is suspect: its holder's been away
    /// past the sighting's time.
    pub fn expire(&self) -> Result<usize> {
        let started = Instant::now();
        let conn = self.db.conn();
        let mut forgotten: usize = 0;
        let cutoff = self.cutoff();
        let old: Vec<(i64, Vec<u8>, String, i64)> = conn
            .prepare_cached("SELECT block, label, peer, seen FROM sightings WHERE seen < ?1")?
            .query_map([cutoff], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut delete = conn.prepare_cached("DELETE FROM sightings WHERE block = ?1 AND label = ?2")?;
        let mut suspect = conn.prepare_cached("INSERT OR IGNORE INTO suspects (block) VALUES (?1)")?;
        for (block, label, peer, seen) in old {
            if !PeerId::from_str(&peer).is_ok_and(|peer| self.believed(&peer, seen, cutoff)) {
                forgotten = forgotten.saturating_add(delete.execute(params![block, label])?);
                suspect.execute([block])?;
            }
        }
        self.expired.set(Some((Instant::now(), started.elapsed())));
        Ok(forgotten)
    }
}

/// A hash of a block and a peer, uniform in (0, 1).
fn draw(key: &[u8], peer: &PeerId) -> f64 {
    let hash = sha2::Sha256::new().chain_update(key).chain_update(peer.to_bytes()).finalize();
    let x = hash.first_chunk::<4>().map_or(0, |bytes| u32::from_be_bytes(*bytes));
    (f64::from(x) + 1.0) / (f64::from(u32::MAX) + 2.0)
}

/// A peer's rendezvous score for a block, weighted: the highest wins, and
/// each peer wins in proportion to its weight.
pub(crate) fn score(key: &[u8], peer: &PeerId, weight: f64) -> f64 {
    -weight / draw(key, peer).ln()
}

/// The holder of a block responsible for it: the same answer from every
/// node which knows the same holders.
pub fn first_holder<'a>(key: &[u8], holders: impl IntoIterator<Item = &'a PeerId>) -> Option<PeerId> {
    holders.into_iter().max_by(|a, b| score(key, a, 1.0).total_cmp(&score(key, b, 1.0))).copied()
}

/// How many copies of a block these holders' make, counted twice: the
/// volumes holding it, a volume two share, as a NAS both mount, once;
/// and the holders with a copy, each of which can reach it.
///
/// What risks copies share isn't counted: a risk every member shares, a
/// mount source say, would make every copy past the first worth nothing,
/// though each guards against its own volume failing. Risks keep two
/// copies of a node's off one disk, which is placement's.
pub(crate) fn counts<'a>(holdings: impl IntoIterator<Item = &'a [Replica]>) -> Counts {
    let mut seen: BTreeSet<&[u8]> = BTreeSet::new();
    let mut nodes = 0usize;
    for replicas in holdings {
        if !replicas.is_empty() {
            nodes = nodes.saturating_add(1);
        }
        seen.extend(replicas.iter().map(|replica| replica.label.as_slice()));
    }
    Counts { volumes: seen.len(), nodes }
}

/// Where to send a block of `size` bytes, of which there are `now`
/// copies, none held by these members, so a copy sent adds a node and a
/// volume.
///
/// Of the members whose copy would be worth more than space would cost
/// them with it and what's been sent them already (`sent`), the one with
/// the highest rendezvous score, weighted by `1 / cost`, so emptier
/// members win in proportion. One without room for it isn't sent it: it
/// would only refuse it.
pub fn choose<'a>(key: &[u8], now: Counts, offers: impl IntoIterator<Item = (&'a PeerId, &'a Offer)>, worth: Worth, size: u64, sent: &BTreeMap<PeerId, u64>) -> Option<PeerId> {
    let with = now.and_node();
    offers
        .into_iter()
        .filter_map(|(peer, offer)| {
            let more = sent.get(peer).copied().unwrap_or_default().saturating_add(size);
            if offer.free.is_some_and(|free| free < more) {
                return None;
            }
            let cost = balance::cost(offer.fill, more);
            worth.outweighs(now, with, cost).then(|| (*peer, balance::weight(cost)))
        })
        .max_by(|(a, wa), (b, wb)| score(key, a, *wa).total_cmp(&score(key, b, *wb)))
        .map(|(peer, _)| peer)
}

/// Answer an advert: the copies held here of what it names, noting the
/// advertiser's copies of those, and where this node would keep a block.
pub fn answer_advert(catalog: &Catalog, sightings: &Sightings, peer: &PeerId, advert: &Advert) -> Result<Haves> {
    let (mut held, mut said) = (Vec::new(), Vec::new());
    for (key, theirs) in &advert.blocks {
        let Ok(multihash) = decode(key) else {
            continue;
        };
        if multihash.code() == IDENTITY || !catalog.has(multihash.as_ref())? || !catalog.visible(multihash.as_ref())? {
            continue;
        }
        said.push((key.as_slice(), Some(theirs.as_slice())));
        held.push((key.clone(), catalog.replicas(multihash.as_ref())?));
    }
    sightings.note(peer, said)?;
    Ok(Haves { held, offer: Some(offered(catalog)?), otherwise: Vec::new() })
}

/// Answer an advert comparing what's said: which of the blocks held here
/// this node has heard otherwise of.
///
/// The copies it names aren't noted, as audits see to those, and each noted is a write: answering 512 at a time
/// held a node on a slow disk for seconds.
pub fn answer_comparing(catalog: &Catalog, advert: &Advert) -> Result<Haves> {
    let mut otherwise = Vec::new();
    for ((key, _), said) in advert.blocks.iter().zip(&advert.said) {
        let Ok(multihash) = decode(key) else {
            continue;
        };
        if multihash.code() != IDENTITY
            && catalog.has(multihash.as_ref())?
            && catalog.visible(multihash.as_ref())?
            && *said != super::structure::said_of(catalog, multihash.as_ref())?
        {
            otherwise.push(key.clone());
        }
    }
    Ok(Haves { otherwise, ..Haves::default() })
}

/// Where this node would keep a block it's sent: where space costs it
/// least, with the room there, and within the account's quota; and how
/// full it is.
pub fn offered(catalog: &Catalog) -> Result<Offer> {
    let mut offer = catalog.offer()?;
    if let Some((_, left)) = catalog.quota_left()? {
        offer.free = Some(offer.free.map_or(left, |free| free.min(left)));
    }
    Ok(offer)
}

/// Keep what's pushed, if there's room and each block matches its CID,
/// noting the sender's copies of what's kept.
///
/// A node does this with `begin_push` and `finish_push`, uploading in
/// another thread between.
#[cfg(test)]
pub fn answer_push(catalog: &Catalog, sightings: &Sightings, peer: &PeerId, push: Push) -> Result<Kept> {
    let Some((answering, upload)) = begin_push(catalog, push)? else {
        return Ok(Kept::default());
    };
    finish_push(catalog, sightings, peer, answering, upload.run())
}

/// A push being answered: what of it matched its CIDs, with the sender's
/// copies of each, and where what needed no uploading went.
pub struct Answering {
    verified: Vec<(Link, Block, Vec<Replica>)>,
    placed: Placed,
}

/// Begin to answer a push, if there's room for it.
///
/// Each block's checked against its CID, and leaves bound for a store
/// where writing's slow, as on a remote volume, are left to the upload
/// returned, for another thread, so the node goes on meanwhile. Its
/// answer's from `finish_push`.
pub fn begin_push(catalog: &Catalog, push: Push) -> Result<Option<(Answering, Upload)>> {
    let mut steps = crate::doing::Steps::new("beginning to answer a push");
    let size = push.room_needed();
    if catalog.room()?.is_some_and(|room| size > room) {
        return Ok(None);
    }
    // Nor past what the account's allowed
    if catalog.quota_left()?.is_some_and(|(_, left)| size > left) {
        return Ok(None);
    }
    steps.done("looking at the room left");
    let mut verified = Vec::new();
    let mut copies = push.copies.into_iter();
    for (cid, data) in push.blocks {
        let theirs = copies.next().unwrap_or_default();
        let Ok(link) = Link::decode(&cid) else {
            continue;
        };
        let Ok(block) = Block::verify(link.clone().into(), data.into_vec().into_boxed_slice()) else {
            continue;
        };
        verified.push((link, block, theirs));
    }
    steps.done("verifying");
    let (placed, upload) = catalog.start_putting(&verified.iter().map(|(_, block, _)| block).collect::<Vec<_>>())?;
    steps.done("placing");
    Ok(Some((Answering { verified, placed }, upload)))
}

/// Finish answering a push with what was uploaded of it: everything put
/// and recorded, and the sender's copies of each noted. Returns what's
/// kept, and the copies here of each.
pub fn finish_push(catalog: &Catalog, sightings: &Sightings, peer: &PeerId, answering: Answering, uploaded: Uploaded) -> Result<Kept> {
    let mut steps = crate::doing::Steps::new("answering a push");
    let Answering { verified, placed } = answering;
    catalog.put_uploaded(&verified.iter().map(|(link, block, _)| (block, link.version())).collect::<Vec<_>>(), placed, uploaded)?;
    steps.done("putting blocks");
    let mut kept = Vec::new();
    for (link, _, theirs) in verified {
        if link.hashcode() != IDENTITY {
            for replica in &theirs {
                sightings.see(link.multihash(), peer, replica)?;
            }
        }
        steps.done("noting the sender's copies");
        kept.push((ByteBuf::from(link.multihash().to_bytes()), catalog.replicas(link.multihash())?));
        steps.done("counting copies here");
    }
    Ok(Kept { kept })
}

/// Take in a push from a machine that doesn't host the account's user, of
/// what's shared with them: claims, which count as the claims here say,
/// and nothing else. Returns them, kept.
pub fn answer_guest_push(catalog: &Catalog, push: Push) -> Result<(Kept, Vec<crate::claim::Claim>)> {
    let mut kept = Vec::new();
    let mut claims = Vec::new();
    for (cid, data) in push.blocks {
        let Ok(link) = Link::decode(&cid) else {
            continue;
        };
        let Ok(block) = Block::verify(link.clone().into(), data.into_vec().into_boxed_slice()) else {
            continue;
        };
        let Some(claim) = crate::claim::Claim::parse(block.data()) else {
            continue;
        };
        catalog.put_block(&block, link.version())?;
        kept.push((ByteBuf::from(link.multihash().to_bytes()), Vec::new()));
        claims.push(claim);
    }
    Ok((Kept { kept }, claims))
}

/// Hold what a visitor pushed for a user whose view of an anchor it may
/// write, or pass on. Returns what was kept, and the sets and grants.
///
/// Blocks and sets are taken if it may write, grants on anchors if it may
/// pass on, and signs; no other claims. What counts is as the user's view
/// says.
pub fn answer_visitor_push(catalog: &Catalog, push: Push, write: bool, grant: bool) -> Result<(Kept, Vec<crate::claim::Claim>)> {
    let mut kept = Vec::new();
    let mut said = Vec::new();
    for (cid, data) in push.blocks {
        let Ok(link) = Link::decode(&cid) else {
            continue;
        };
        let Ok(block) = Block::verify(link.clone().into(), data.into_vec().into_boxed_slice()) else {
            continue;
        };
        match crate::claim::Claim::parse(block.data()) {
            Some(claim @ crate::claim::Claim::Set(_)) if write => said.push(claim),
            Some(crate::claim::Claim::Grant(given)) if grant && given.on().is_some() => said.push(crate::claim::Claim::Grant(given)),
            Some(crate::claim::Claim::Sign(_)) => {},
            None if write => {},
            _ => continue,
        }
        catalog.put_block(&block, link.version())?;
        kept.push((ByteBuf::from(link.multihash().to_bytes()), Vec::new()));
    }
    Ok((Kept { kept }, said))
}

/// What an audit did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Blocks advertised as short.
    pub advertised: usize,
    /// Copies sent and kept.
    pub copied: usize,
    /// Second copies made here, on another of this node's volumes, of
    /// what no member would take.
    pub here: usize,
    /// Blocks still short, with no member to raise them.
    pub short: usize,
}

/// A block being audited: who holds copies, and who's been passed over.
#[derive(Debug)]
struct Holding {
    holders: BTreeMap<PeerId, Vec<Replica>>,
    passed: BTreeSet<PeerId>,
    pushing: bool,
    /// What its copies are worth, as its nearest keeps say or as the audit
    /// runs with; None for a client's, which want only a member's copy.
    worth: Option<Worth>,
}

impl Holding {
    /// Whether a copy more on another member is worth what space costs
    /// it.
    fn wants(&self, now: Counts, cost: f64) -> bool {
        self.worth.map_or(now.nodes == 0, |worth| worth.outweighs(now, now.and_node(), cost))
    }

    /// Whether it's short of the copies it wants, of either count.
    fn short(&self, now: Counts) -> bool {
        now.volumes.min(now.nodes) < self.worth.map_or(1, |worth| worth.n)
    }
}

/// Settle for a second copy of a block here, on another of this node's
/// volumes, if one's worth what space costs there: what it adds to the
/// volumes holding the block, as the node holding it is counted already.
/// Returns whether one was made. Only while the step that began at `began`
/// hasn't held the loop for long: on a remote volume each copy is an
/// upload, and what's left is seen to as its block comes up again.
fn settle_here(catalog: &Catalog, key: Key<'_>, worth: Option<Worth>, now: Counts, began: Instant) -> Result<bool> {
    if began.elapsed() >= super::pace::HELD {
        return Ok(false);
    }
    let Some(worth) = worth.filter(|_| now.nodes > 0) else {
        return Ok(false);
    };
    let size = catalog.held_size(key)?.unwrap_or_default();
    let Some(f) = catalog.second_for(key, size, worth.adds(now, now.and_volume()))? else {
        return Ok(false);
    };
    Ok(catalog.second_copy(key, f)?)
}

/// Pushes to send: to whom, what, and the blocks' multihashes.
pub type Pushes = Vec<(PeerId, Push, Vec<Vec<u8>>)>;

/// Auditing what this node holds, and raising what's short.
pub struct Audit {
    me: PeerId,
    blocks: BTreeMap<Vec<u8>, Holding>,
    offers: BTreeMap<PeerId, Offer>,
    /// Adverts sent: to whom, and naming what.
    adverts: HashMap<OutboundRequestId, (PeerId, Vec<Vec<u8>>)>,
    /// Pushes sent: to whom, and of what.
    pushes: HashMap<OutboundRequestId, (PeerId, Vec<Vec<u8>>)>,
    /// Rounds of pushes decided.
    rounds: usize,
    /// What's been sent each member, which its offer doesn't count.
    sent: BTreeMap<PeerId, u64>,
    report: Report,
}

impl Audit {
    /// Audit these blocks: find those another copy of would be worth more
    /// than space costs the member it costs least (`scales.cost`), or
    /// whose copies elsewhere are due to be sighted again, and which
    /// this node is responsible for among the holders it knows of,
    /// connected or itself. Returns the audit and the adverts to send
    /// every peer. Unless `own` counts, what's here counts for nothing, as
    /// a client's copies, a cache, count for nothing to the mesh: what it
    /// holds is short till a member holds it, whatever risks they share,
    /// and no longer, as the member's audits see to the rest.
    /// Its parts are timed as `steps`: so it was seen that copies onto
    /// another disk here, made as they were decided, held miny's loop for
    /// seconds, where now they're handed to a thread (`copying_here`).
    pub fn start(
        catalog: &Catalog,
        sightings: &Sightings,
        (me, own): (PeerId, bool),
        peers: &[PeerId],
        scales: Scales,
        keys: impl IntoIterator<Item = Multihash>,
        steps: &mut crate::doing::Steps,
    ) -> Result<(Self, Vec<Advert>)> {
        let began = Instant::now();
        sightings.expire_in_turn()?;
        steps.done("forgetting old sightings");
        let mut audit = Self {
            me,
            blocks: BTreeMap::new(),
            offers: BTreeMap::new(),
            adverts: HashMap::new(),
            pushes: HashMap::new(),
            rounds: 0,
            sent: BTreeMap::new(),
            report: Report::default(),
        };
        let mut adverts = Vec::new();
        let mut advert = Advert::default();
        for key in keys {
            if key.code() == IDENTITY || audit.blocks.contains_key(&key.to_bytes()) {
                continue;
            }
            // What nothing keeps is a cache, to be collected, worth no
            // copies: `hk add --no-keep` is to be left so, and `hk add
            // --copies` says how many it wants as it's added
            if own && !catalog.kept_under(key.as_ref())? {
                steps.done("whether each is kept");
                continue;
            }
            steps.done("whether each is kept");
            let ours = if own { catalog.replicas(key.as_ref())? } else { Vec::new() };
            // A client's done once a member holds it, whose audits see to
            // the rest
            let worth = if own { Some(scales.worth(catalog.copies_target(key.as_ref(), scales.copies)?)) } else { None };
            steps.done("each one's copies and worth");
            let mut holding = Holding { holders: BTreeMap::new(), passed: BTreeSet::new(), pushing: false, worth };
            for (peer, replica) in sightings.of(key.as_ref())? {
                if peers.contains(&peer) {
                    holding.holders.entry(peer).or_default().push(replica);
                }
            }
            let have = counts(std::iter::once(ours.as_slice()).chain(holding.holders.values().map(Vec::as_slice)));
            let settled = !holding.wants(have, scales.cost) && !sightings.stale(key.as_ref())?;
            steps.done("each one's sightings");
            if settled {
                // No member would take one, so it settles for another disk
                // here, if that's worth its space
                if own && !ours.is_empty() && settle_here(catalog, key.as_ref(), holding.worth, have, began)? {
                    audit.report.here = audit.report.here.saturating_add(1);
                }
                steps.done("copying onto another disk here");
                continue;
            }
            let bytes = key.to_bytes();
            if first_holder(&bytes, holding.holders.keys().chain([&me])) != Some(me) {
                continue;
            }
            holding.holders.insert(me, ours.clone());
            advert.blocks.push((ByteBuf::from(bytes.clone()), ours));
            audit.blocks.insert(bytes, holding);
            if advert.blocks.len() >= ADVERT_BATCH {
                adverts.push(std::mem::take(&mut advert));
            }
        }
        if !advert.blocks.is_empty() {
            adverts.push(advert);
        }
        audit.report.advertised = audit.blocks.len();
        Ok((audit, adverts))
    }

    pub fn sent_advert(&mut self, request: OutboundRequestId, peer: PeerId, advert: &Advert) {
        self.adverts.insert(request, (peer, advert.blocks.iter().map(|(key, _)| key.to_vec()).collect()));
    }

    pub fn sent_push(&mut self, request: OutboundRequestId, peer: PeerId, keys: Vec<Vec<u8>>) {
        self.pushes.insert(request, (peer, keys));
    }

    /// Whether this sent an advert as this request. Adverts and pushes are
    /// counted apart, so one of each may share an id.
    pub fn advertised(&self, request: OutboundRequestId) -> bool {
        self.adverts.contains_key(&request)
    }

    /// Whether this sent a push as this request.
    pub fn pushed(&self, request: OutboundRequestId) -> bool {
        self.pushes.contains_key(&request)
    }

    /// Take in a member's answer to an advert: its copies, sighted, and
    /// its offer.
    pub fn haves(&mut self, sightings: &Sightings, request: OutboundRequestId, haves: Haves) -> Result<()> {
        let Some((peer, asked)) = self.adverts.remove(&request) else {
            return Ok(());
        };
        if let Some(offer) = haves.offer {
            self.offers.insert(peer, offer);
        }
        let mut held: BTreeMap<Vec<u8>, Vec<Replica>> = haves.held.into_iter().map(|(key, replicas)| (key.into_vec(), replicas)).collect();
        let mut said = Vec::new();
        for key in asked {
            if decode(&key).is_err() {
                continue;
            }
            let Some(holding) = self.blocks.get_mut(&key) else {
                continue;
            };
            let replicas = held.remove(&key);
            match &replicas {
                Some(replicas) => holding.holders.insert(peer, replicas.clone()),
                None => holding.holders.remove(&peer),
            };
            said.push((key, replicas));
        }
        // What's seen is finished with whether or not it can be noted now:
        // sightings are made again, and an audit must go on to its end
        sightings.note(&peer, said.iter().map(|(key, replicas)| (key.as_slice(), replicas.as_deref())))
    }

    /// A member which didn't answer an advert: it offers nothing.
    pub fn advert_failed(&mut self, request: OutboundRequestId) {
        self.adverts.remove(&request);
    }

    /// Take in what a member kept of a push, and pass it over for what it
    /// didn't.
    pub fn kept(&mut self, sightings: &Sightings, request: OutboundRequestId, kept: Kept) -> Result<()> {
        let Some((peer, keys)) = self.pushes.remove(&request) else {
            return Ok(());
        };
        let mut said = Vec::new();
        let mut kept: BTreeMap<Vec<u8>, Vec<Replica>> = kept.kept.into_iter().map(|(key, replicas)| (key.into_vec(), replicas)).collect();
        for key in keys {
            let Some(holding) = self.blocks.get_mut(&key) else {
                continue;
            };
            holding.pushing = false;
            match kept.remove(&key) {
                Some(replicas) => {
                    holding.holders.insert(peer, replicas.clone());
                    self.report.copied = self.report.copied.saturating_add(1);
                    said.push((key, replicas));
                },
                None => {
                    holding.passed.insert(peer);
                },
            }
        }
        // As in `haves`
        sightings.note(&peer, said.iter().map(|(key, replicas)| (key.as_slice(), Some(replicas.as_slice()))))
    }

    /// A push which got no answer: pass its target over.
    pub fn push_failed(&mut self, request: OutboundRequestId) {
        let Some((peer, keys)) = self.pushes.remove(&request) else {
            return;
        };
        for key in keys {
            if let Some(holding) = self.blocks.get_mut(&key) {
                holding.pushing = false;
                holding.passed.insert(peer);
            }
        }
    }

    /// Whether every advert and push has been answered, or given up on.
    pub fn waiting(&self) -> bool {
        !self.adverts.is_empty() || !self.pushes.is_empty()
    }

    /// Once nothing's awaited, say what to push to whom: each block still
    /// short, to the member chosen for it. None means the audit's done.
    pub fn decide(&mut self, catalog: &Catalog) -> Result<Option<Pushes>> {
        if self.waiting() {
            return Ok(Some(Vec::new()));
        }
        let first = self.rounds == 0;
        self.rounds = self.rounds.saturating_add(1);
        let began = Instant::now();
        let mut targets: BTreeMap<PeerId, Vec<Vec<u8>>> = BTreeMap::new();
        let mut settled = Vec::new();
        for (key, holding) in &mut self.blocks {
            let now = counts(holding.holders.values().map(Vec::as_slice));
            if !holding.wants(now, f64::NEG_INFINITY) {
                settled.push(key.clone());
                continue;
            }
            // A holder learned of only now may be the one responsible; once
            // this node's sent a copy, it sees the block through
            if first && first_holder(key, holding.holders.keys()) != Some(self.me) {
                settled.push(key.clone());
                continue;
            }
            let offers = self.offers.iter().filter(|(peer, _)| !holding.holders.contains_key(peer) && !holding.passed.contains(peer));
            let size = decode(key).ok().map(|key| catalog.held_size(key.as_ref())).transpose()?.flatten().unwrap_or_default();
            let Some(target) = choose(key, now, offers, holding.worth.unwrap_or(Worth::EVERYTHING), size, &self.sent) else {
                // No member takes it, so it settles for another disk here
                if holding.holders.get(&self.me).is_some_and(|ours| !ours.is_empty())
                    && let Ok(multihash) = decode(key)
                    && settle_here(catalog, multihash.as_ref(), holding.worth, now, began)?
                {
                    self.report.here = self.report.here.saturating_add(1);
                }
                else if holding.short(now) {
                    self.report.short = self.report.short.saturating_add(1);
                }
                settled.push(key.clone());
                continue;
            };
            holding.pushing = true;
            let sent = self.sent.entry(target).or_default();
            *sent = sent.saturating_add(size);
            targets.entry(target).or_default().push(key.clone());
        }
        for key in settled {
            self.blocks.remove(&key);
        }
        let mut pushes = Vec::new();
        for (peer, keys) in targets {
            let mut push = Push::default();
            let (mut size, mut batch) = (0usize, Vec::new());
            for key in keys {
                let block = decode(&key).ok().map(|multihash| catalog.read_block(multihash.as_ref())).transpose()?.flatten();
                let Some(block) = block else {
                    self.blocks.remove(&key);
                    self.report.short = self.report.short.saturating_add(1);
                    continue;
                };
                if !push.blocks.is_empty() && size.saturating_add(block.data().len()) > BUDGET {
                    pushes.push((peer, std::mem::take(&mut push), std::mem::take(&mut batch)));
                    size = 0;
                }
                size = size.saturating_add(block.data().len());
                push.add(catalog, &block)?;
                batch.push(key);
            }
            if !push.blocks.is_empty() {
                pushes.push((peer, push, batch));
            }
        }
        Ok((!pushes.is_empty()).then_some(pushes))
    }

    pub fn report(&self) -> Report {
        self.report.clone()
    }
}

/// How many times as long as `Sightings::expire` took it's left before it's
/// done again.
const EXPIRING: u32 = 100;

/// The interval the trickle keeps when there's nothing to do.
pub const CALM: Duration = Duration::from_mins(1);

/// The interval it keeps when there is.
pub const ALERT: Duration = Duration::from_secs(2);

/// How many files imported in place the trickle looks at each tick, to
/// notice any gone or changed which no watch did.
pub const EXTERNAL: usize = 64;

/// About how often, while calm, the trickle's walk comes round to each
/// block, as a share of how long sightings are believed in: once, as a
/// check on what no event says, a copy a member lost without saying while it stayed connected.
/// What a member lets go of, or holds when it leaves or is away past its
/// sightings' time, is suspect (`Sightings::suspects`) and audited
/// within a tick.
const REVISITS: u32 = 1;

/// The most blocks waiting to be trimmed for having been newly sighted
/// elsewhere (`Sightings::spare`).
const SPARE: usize = 1024;

/// The most of what's arrived audited at once.
pub const FRESH: usize = 256;

/// Auditing and trimming as one trickle, a few blocks at a time, at a
/// pace that answers to what it finds.
///
/// Copies made means more may be needed, so it hurries, halving its
/// interval down to `ALERT`; nothing to do and it relaxes, back up to
/// `CALM`. A member coming or going alarms it. Blocks no member can raise
/// don't count, or they'd keep it hurrying for nothing.
///
/// Each tick audits what's arrived since the last, so new blocks find
/// copies within seconds; what's suspect, as a copy elsewhere stopped
/// counting (`Sightings::suspects`); and the next page of a walk through
/// everything here from the least used up (`store::uses::walk`), sized
/// so that at the calm pace each block comes up `REVISITS` times in a
/// sighting's life. That page is weighed both ways: audited for a copy
/// more, and trimmed for one fewer. A trim is due again by the share of
/// what the last let go of (`trim::pause`), and a tick it's due takes a
/// whole trim's batch.
#[derive(Debug, Clone)]
pub struct Trickle {
    interval: Duration,
}

impl Default for Trickle {
    fn default() -> Self {
        Self { interval: ALERT }
    }
}

impl Trickle {
    /// How many blocks of `blocks` to walk through each tick, sightings being
    /// believed in for `ttl`: all of them, if that's too short for less.
    pub fn sample_size(blocks: u64, ttl: Duration) -> usize {
        let revisit = ttl.checked_div(REVISITS).unwrap_or_default().as_secs().max(1);
        let size = blocks.saturating_mul(CALM.as_secs()).div_ceil(revisit).min(blocks);
        usize::try_from(size).unwrap_or(usize::MAX).max(1)
    }

    /// Answer what a tick found: whether copies were made, or more has
    /// arrived than one tick audits.
    pub fn observe(&mut self, report: &Report, more: bool) {
        self.interval = if report.copied > 0 || more {
            self.interval.checked_div(2).unwrap_or(ALERT).max(ALERT)
        } else {
            self.interval.saturating_add(self.interval.checked_div(4).unwrap_or_default()).min(CALM)
        };
    }

    /// Something changed which may have left blocks short.
    pub const fn alarm(&mut self) {
        self.interval = ALERT;
    }

    pub const fn interval(&self) -> Duration {
        self.interval
    }

    /// How long until the next tick: the interval, give or take a fifth,
    /// so nodes don't fall into step.
    pub fn delay(&self) -> Duration {
        let mut byte = [0u8];
        let _ = getrandom::getrandom(&mut byte);
        // 0.8 to 1.2 of the interval
        let [byte] = byte;
        let fifths = 0.8 + 0.4 * f64::from(byte) / 255.0;
        self.interval.mul_f64(fifths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::balance::Fill;

    fn offer(risks: &[&str]) -> Offer {
        Offer { risks: risks.iter().map(|&risk| risk.to_owned()).collect(), free: None, fill: None }
    }

    fn replica(label: u8, risks: &[&str]) -> Replica {
        Replica { label: vec![label], risks: risks.iter().map(|&risk| risk.to_owned()).collect() }
    }

    const TWO: Worth = Worth::even(2, 0.1);

    /// `k` copies, one to a node.
    const fn each(k: usize) -> Counts {
        Counts { volumes: k, nodes: k }
    }

    fn pick<'a>(key: &[u8], now: usize, offers: impl IntoIterator<Item = (&'a PeerId, &'a Offer)>, worth: Worth) -> Option<PeerId> {
        choose(key, each(now), offers, worth, 10, &BTreeMap::new())
    }

    /// Each trim asks whether another member holds copies on this node's
    /// volumes: found by their labels, not by reading every sighting.
    #[test]
    fn whether_a_volume_is_shared_is_looked_up() {
        let db = crate::store::Db::memory().expect("db");
        let _sightings = Sightings::open(db.clone()).expect("sightings");
        let plan: String = db.conn().query_row("EXPLAIN QUERY PLAN SELECT 1 FROM sightings WHERE label = ?1 LIMIT 1", [[0u8; 16]], |row| row.get(3)).expect("plan");
        assert!(plan.starts_with("SEARCH"), "{plan}");
    }

    #[test]
    fn a_member_without_room_isnt_chosen() {
        let (a, b) = (PeerId::random(), PeerId::random());
        let offers = BTreeMap::from([(a, offer(&["volume:2"])), (b, offer(&["volume:3"]))]);
        assert!(pick(&[0], 1, &offers, TWO).is_some());
        // Already enough, as members of unknown fill are at half full
        assert_eq!(pick(&[0], 2, &offers, TWO), None);
        let full = BTreeMap::from([(a, Offer { free: Some(0), ..offer(&["volume:2"]) }), (b, offer(&["volume:3"]))]);
        for key in 0..32u8 {
            assert_eq!(pick(&[key], 1, &full, TWO), Some(b));
        }
        let none = BTreeMap::from([(a, Offer { free: Some(5), ..offer(&["volume:2"]) })]);
        assert_eq!(pick(&[0], 1, &none, TWO), None, "nor one with less room than the block");
    }

    #[test]
    fn a_copy_goes_where_its_worth_what_space_costs() {
        let a = PeerId::random();
        let at = |stored: u64| BTreeMap::from([(a, Offer { fill: Some(Fill { stored, capacity: 1000 }), ..offer(&["volume:3"]) })]);
        // A third copy of two is worth 0.1: taken while space costs less
        assert_eq!(pick(&[0], 2, &at(50), TWO), Some(a), "under 9% full");
        assert_eq!(pick(&[0], 2, &at(100), TWO), None, "past it, counting the block");
        // What's sent already counts
        let sent = BTreeMap::from([(a, 40)]);
        assert_eq!(choose(&[0], each(2), &at(50), TWO, 10, &sent), None);
        // A client's wants a member's copy wherever there's room
        assert_eq!(pick(&[0], 0, &at(990), Worth::EVERYTHING), Some(a));
    }

    #[test]
    fn copies_are_counted_by_volume_and_by_node() {
        let (one, two, three) = ([replica(1, &["volume:1"])], [replica(2, &["volume:2", "overlay:overlay"])], [replica(3, &["volume:3", "overlay:overlay"])]);
        assert_eq!(counts([one.as_slice(), two.as_slice(), three.as_slice()]), each(3), "a risk they share is no matter");
        let shared = [replica(1, &["volume:1"])];
        assert_eq!(counts([one.as_slice(), shared.as_slice()]), Counts { volumes: 1, nodes: 2 }, "two nodes mounting one volume");
        assert_eq!(counts([one.as_slice(), &[]]), each(1), "one that says it holds none");
        let both = [replica(1, &["volume:1"]), replica(4, &["volume:4"])];
        assert_eq!(counts([both.as_slice(), two.as_slice()]), Counts { volumes: 3, nodes: 2 }, "two volumes on one node");
    }

    #[test]
    fn targets_spread_by_what_space_costs() {
        let peers: Vec<PeerId> = (0..3).map(|_| PeerId::random()).collect();
        // Space costs the first a third of what it costs the others
        let fill = |peer: usize| Fill { stored: if peer == 0 { 1000 } else { 2500 }, capacity: 10_000 };
        let offers: BTreeMap<PeerId, Offer> = peers.iter().enumerate().map(|(i, peer)| (*peer, Offer { fill: Some(fill(i)), ..offer(&[&format!("volume:{i}")]) })).collect();
        let mut wins = [0usize; 3];
        for key in 0..3000u16 {
            let target = pick(&key.to_be_bytes(), 1, &offers, TWO).expect("target");
            if let Some(win) = peers.iter().position(|peer| *peer == target).and_then(|i| wins.get_mut(i)) {
                *win = win.saturating_add(1);
            }
        }
        // 3:1:1, give or take
        assert!(wins.iter().all(|&win| win > 300), "{wins:?}");
        assert!(wins[0] > 1500 && wins[0] < 2100, "{wins:?}");
        // Whatever order a node knows the offers in
        assert_eq!(pick(&[7], 1, &offers, TWO), pick(&[7], 1, offers.iter().rev(), TWO));
    }

    #[test]
    fn one_holder_is_responsible() {
        let holders: Vec<PeerId> = (0..4).map(|_| PeerId::random()).collect();
        let mut firsts = BTreeSet::new();
        for key in 0..64u8 {
            let first = first_holder(&[key], &holders).expect("first");
            assert_eq!(first_holder(&[key], holders.iter().rev()), Some(first), "the order known in doesn't matter");
            firsts.insert(first);
        }
        assert_eq!(firsts.len(), 4, "each is responsible for some");
    }

    #[test]
    fn the_trickle_hurries_when_theres_work_and_relaxes_when_not() {
        let mut trickle = Trickle::default();
        assert_eq!(trickle.interval(), ALERT);
        for _ in 0..30 {
            trickle.observe(&Report::default(), false);
        }
        assert_eq!(trickle.interval(), CALM);
        trickle.observe(&Report { advertised: 3, copied: 0, short: 3, here: 0 }, false);
        assert_eq!(trickle.interval(), CALM, "what no one can raise is no reason to hurry");
        trickle.observe(&Report { advertised: 3, copied: 1, short: 0, here: 0 }, false);
        assert_eq!(trickle.interval(), CALM / 2);
        trickle.observe(&Report::default(), true);
        assert_eq!(trickle.interval(), CALM / 4);
        trickle.alarm();
        assert_eq!(trickle.interval(), ALERT);
        let delay = trickle.delay();
        assert!(delay >= ALERT.mul_f64(0.79) && delay <= ALERT.mul_f64(1.21), "{delay:?}");
    }

    #[test]
    fn samples_visit_every_block_about_as_often_as_asked() {
        assert_eq!(Trickle::sample_size(0, TTL), 1);
        // A tick a minute, every block about once a week
        assert_eq!(Trickle::sample_size(75_600, TTL), 8);
        assert_eq!(Trickle::sample_size(1_000_000, TTL), 100);
        // A shorter life, a bigger sample, but never more than there is
        assert_eq!(Trickle::sample_size(75_600, TTL / 7), 53);
        assert_eq!(Trickle::sample_size(100, Duration::from_mins(1)), 100);
    }

    fn catalog_of(n: u8) -> (Db, Catalog, Vec<Block>) {
        let db = Db::memory().expect("db");
        let catalog = Catalog::standard(db.clone()).expect("catalog");
        let blocks: Vec<Block> = (0..n).map(|i| Block::hash(crate::cid::Cidv1Spec::default(), vec![i, 0x5a].into())).collect();
        for block in &blocks {
            catalog.put_block(block, crate::cid::CidVersion::V1).expect("put");
        }
        (db, catalog, blocks)
    }

    #[test]
    fn a_push_past_the_accounts_quota_is_refused() {
        let (db, mut catalog, _) = catalog_of(0);
        let sightings = Sightings::open(db).expect("sightings");
        let peer = libp2p::identity::Keypair::generate_ed25519().public().to_peer_id();
        let block = |data: &[u8]| Block::hash(crate::cid::Cidv1Spec::default(), data.into());
        let push = |block: &Block| Push {
            blocks: vec![(ByteBuf::from(block.cid().to_bytes()), ByteBuf::from(block.data().to_vec()))],
            copies: Vec::new(),
            user: None,
            guest: false,
        };
        catalog.set_quota(Some(100));
        let small = block(&[1; 60]);
        let kept = answer_push(&catalog, &sightings, &peer, push(&small)).expect("push");
        assert_eq!(kept.kept.len(), 1);
        assert_eq!(catalog.quota_left().expect("left"), Some((100, 40)));
        // Another 60 bytes would be 120
        let more = block(&[2; 60]);
        assert!(answer_push(&catalog, &sightings, &peer, push(&more)).expect("push").kept.is_empty());
        assert!(!catalog.has(more.cid().multihash()).expect("has"));
        // And its offers say as much
        let advert = Advert::default();
        assert_eq!(answer_advert(&catalog, &sightings, &peer, &advert).expect("advert").offer.and_then(|offer| offer.free), Some(40));
    }

    #[test]
    fn claims_are_taken_however_full_a_node_is() {
        let (db, mut catalog, _) = catalog_of(0);
        let sightings = Sightings::open(db).expect("sightings");
        let peer = libp2p::identity::Keypair::generate_ed25519().public().to_peer_id();
        let push = |blocks: &[&Block]| Push {
            blocks: blocks.iter().map(|block| (ByteBuf::from(block.cid().to_bytes()), ByteBuf::from(block.data().to_vec()))).collect(),
            copies: Vec::new(),
            user: None,
            guest: false,
        };
        catalog.set_quota(Some(10));
        let leaf = Block::hash(crate::cid::Cidv1Spec::default(), vec![7; 60].into());
        let cid = |n: u8| Link::from(Block::hash(crate::cid::Cidv1Spec::default(), vec![n].into()).cid().clone());
        // A keep of one block dissolves into its CID; of two, it's hashed
        let dissolved = crate::claim::Claim::Keep(crate::claim::Keep::new([leaf.cid().clone().into()]).expect("keep")).block();
        let hashed = crate::claim::Claim::Keep(crate::claim::Keep::new([cid(1), cid(2)]).expect("keep")).block();
        assert_eq!(dissolved.cid().hashcode(), IDENTITY);
        assert_ne!(hashed.cid().hashcode(), IDENTITY);
        assert_eq!(push(&[&dissolved, &hashed]).room_needed(), 0);
        assert_eq!(push(&[&dissolved, &hashed, &leaf]).room_needed(), 60);
        // Past what the account may have, the leaf's refused, the claims not
        assert!(answer_push(&catalog, &sightings, &peer, push(&[&leaf])).expect("push").kept.is_empty());
        assert_eq!(answer_push(&catalog, &sightings, &peer, push(&[&hashed])).expect("push").kept.len(), 1);
        assert!(catalog.has(hashed.cid().multihash()).expect("has"));
    }

    #[test]
    fn samples_are_of_whats_here() {
        let (_, catalog, blocks) = catalog_of(50);
        assert_eq!(catalog.block_count().expect("count"), 50);
        let sample = catalog.sample(10).expect("sample");
        assert!(sample.len() > 5 && sample.len() <= 10, "{}", sample.len());
        assert!(sample.iter().all(|key| catalog.has(key.as_ref()).expect("has")));
        let all = catalog.sample(1000).expect("sample");
        assert!(all.len() <= 50 && all.len() > 40, "{}", all.len());
        // What's arrived, in order, read on from where it was left
        let (first, at) = catalog.fresh_since(0, 30).expect("fresh");
        let (rest, end) = catalog.fresh_since(at, 30).expect("fresh");
        assert_eq!((first.len(), rest.len()), (30, 20));
        assert!(catalog.fresh_since(end, 30).expect("fresh").0.is_empty());
        let keys: Vec<Vec<u8>> = first.iter().chain(&rest).map(Multihash::to_bytes).collect();
        assert_eq!(keys, blocks.iter().map(|block| block.cid().multihash().to_bytes()).collect::<Vec<_>>());
    }

    #[test]
    fn what_nothing_keeps_isnt_audited() {
        let (db, catalog, blocks) = catalog_of(1);
        let block = blocks.first().expect("block");
        let key = decode(&block.cid().multihash().to_bytes()).expect("key");
        let sightings = Sightings::open(db).expect("open");
        let (me, peer) = (PeerId::random(), PeerId::random());
        let advertised = || Audit::start(&catalog, &sightings, (me, true), &[peer], Scales { copies: 2, q: 0.1, q_node: 0.1, cost: 1.0 }, [key.clone()], &mut crate::doing::Steps::new("auditing")).expect("start").0.report.advertised;
        // A cache, to be collected: worth no copies
        assert_eq!(advertised(), 0);
        // Kept, it's short one
        catalog.keep(&crate::cid::AnyCid::V1(block.cid().clone())).expect("keep");
        assert_eq!(advertised(), 1);
    }

    #[test]
    fn copies_elsewhere_are_sighted_again_before_theyre_forgotten() {
        let (db, catalog, blocks) = catalog_of(1);
        let block = blocks.first().expect("block");
        // Kept, as what nothing keeps isn't audited
        catalog.keep(&crate::cid::AnyCid::V1(block.cid().clone())).expect("keep");
        let key = decode(&block.cid().multihash().to_bytes()).expect("key");
        let me = PeerId::random();
        // A peer this node outranks, so it's the one to refresh
        let peer = std::iter::repeat_with(PeerId::random)
            .find(|peer| first_holder(&key.to_bytes(), [&me, peer]) == Some(me))
            .expect("one soon enough");
        let sightings = Sightings::open(db.clone()).expect("open");
        sightings.see(key.as_ref(), &peer, &replica(1, &["volume:01", "disk:elsewhere"])).expect("see");
        // Enough copies, freshly sighted: nothing to say
        let advertised = |sightings: &Sightings| {
            Audit::start(&catalog, sightings, (me, true), &[peer], Scales { copies: 2, q: 0.1, q_node: 0.1, cost: 1.0 }, [key.clone()], &mut crate::doing::Steps::new("auditing")).expect("start").0.report.advertised
        };
        assert_eq!(advertised(&sightings), 0);
        // Four days on, it's due
        db.conn().execute("UPDATE sightings SET seen = seen - 4 * 86400", []).expect("age");
        assert_eq!(advertised(&sightings), 1);
    }

    #[test]
    fn a_peer_connected_since_vouches_for_its_sightings() {
        let (db, _catalog, blocks) = catalog_of(1);
        let key = blocks.first().expect("block").cid().multihash();
        let peer = PeerId::random();
        let sightings = Sightings::open(db).expect("open").with_ttl(Duration::ZERO);
        sightings.connected(peer);
        sightings.see(key, &peer, &replica(1, &["volume:01"])).expect("see");
        std::thread::sleep(Duration::from_millis(1100));
        // Past its time, but the peer's been connected since
        assert_eq!(sightings.of(key).expect("of").len(), 1);
        assert!(!sightings.stale(key).expect("stale"));
        assert_eq!(sightings.expire().expect("expire"), 0);
        assert_eq!(sightings.suspects(10).expect("suspects"), (Vec::new(), false), "nothing's stopped counting");
        sightings.disconnected(&peer);
        assert!(sightings.of(key).expect("of").is_empty());
        assert_eq!(sightings.expire().expect("expire"), 1);
        assert_eq!(sightings.suspects(10).expect("suspects"), (vec![crate::store::owned(key).expect("key")], false), "away past its time, its copy's suspect");
    }

    #[test]
    fn a_copy_newly_seen_of_whats_here_queues_it_for_trimming_once() {
        let (db, _catalog, blocks) = catalog_of(2);
        let keys: Vec<Multihash> = blocks.iter().map(|block| crate::store::owned(block.cid().multihash()).expect("key")).collect();
        let elsewhere: Block = Block::hash(crate::cid::Cidv1Spec::default(), vec![0xff, 0x5a].into());
        let sightings = Sightings::open(db).expect("open");
        let (peer, client) = (PeerId::random(), PeerId::random());
        sightings.uncount(std::collections::HashSet::from([client])).expect("uncount");
        for key in &keys {
            sightings.see(key.as_ref(), &peer, &replica(1, &[])).expect("see");
        }
        sightings.see(elsewhere.cid().multihash(), &peer, &replica(1, &[])).expect("see");
        let bytes = |keys: &[Multihash]| keys.iter().map(Multihash::to_bytes).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(bytes(&sightings.spare(10)), bytes(&keys), "what's here, not what isn't");
        assert!(sightings.spare(10).is_empty(), "taken");
        let first = keys.first().expect("key");
        sightings.see(first.as_ref(), &peer, &replica(1, &[])).expect("see");
        sightings.see(first.as_ref(), &client, &replica(3, &[])).expect("see");
        assert!(sightings.spare(10).is_empty(), "a sighting refreshed, or a client's copy, isn't news");
        sightings.see(first.as_ref(), &peer, &replica(2, &[])).expect("see");
        assert_eq!(bytes(&sightings.spare(1)), bytes(std::slice::from_ref(first)), "a copy on another volume is");
    }

    #[test]
    fn the_walk_is_kept_where_it_got_to() {
        let (db, _catalog, _blocks) = catalog_of(1);
        let sightings = Sightings::open(db).expect("open");
        assert_eq!(sightings.walk().expect("walk"), Walk::default(), "from the start, at first");
        for walk in [Walk::Unused(7), Walk::Used(None), Walk::Used(Some((2_969.981_137_566_14, 42))), Walk::Used(Some((-708.4, i64::MIN))), Walk::default()] {
            sightings.set_walk(walk).expect("set");
            assert_eq!(sightings.walk().expect("walk"), walk);
        }
    }

    #[test]
    fn what_a_member_held_is_suspect_once_it_leaves_till_audited() {
        let (db, _catalog, blocks) = catalog_of(3);
        let keys: Vec<Multihash> = blocks.iter().map(|block| crate::store::owned(block.cid().multihash()).expect("key")).collect();
        let (leaving, staying) = (PeerId::random(), PeerId::random());
        let sightings = Sightings::open(db).expect("open");
        for key in &keys {
            sightings.see(key.as_ref(), &leaving, &replica(1, &[])).expect("see");
        }
        if let Some(key) = keys.first() {
            sightings.see(key.as_ref(), &staying, &replica(2, &[])).expect("see");
        }
        sightings.forget_peer(&staying).expect("forget");
        assert_eq!(sightings.suspects(10).expect("suspects").0.len(), 1, "only what the one leaving held");
        sightings.forget_peer(&leaving).expect("forget");
        // A page at a time, each staying suspect till an audit's started
        let (page, more) = sightings.suspects(2).expect("suspects");
        assert_eq!((page.len(), more), (2, true));
        assert_eq!(sightings.suspects(2).expect("suspects").0, page);
        sightings.cleared(&page).expect("cleared");
        let (rest, more) = sightings.suspects(2).expect("suspects");
        assert_eq!((rest.len(), more), (1, false));
        sightings.cleared(&rest).expect("cleared");
        assert_eq!(sightings.suspects(2).expect("suspects"), (Vec::new(), false));
    }

    #[test]
    fn expiring_waits_for_as_long_as_it_takes() {
        let (db, _catalog, _blocks) = catalog_of(1);
        let sightings = Sightings::open(db).expect("open");
        assert_eq!(sightings.expire_in_turn().expect("expire"), Some(0), "at first");
        let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs)).expect("since boot");
        sightings.expired.set(Some((ago(50), Duration::from_secs(1))));
        assert_eq!(sightings.expire_in_turn().expect("expire"), None, "a second's work, 50 s ago");
        sightings.expired.set(Some((ago(50), Duration::from_millis(1))));
        assert_eq!(sightings.expire_in_turn().expect("expire"), Some(0), "a moment's");
    }

    /// A block let go takes its sightings with it, and `expire` finds
    /// those past their time by when they were seen: it read every
    /// sighting for both, twice each time, half a second on miny.
    #[test]
    fn a_block_let_go_takes_its_sightings_and_expiring_reads_no_whole_table() {
        let (db, catalog, blocks) = catalog_of(2);
        let (gone, kept) = (blocks.first().expect("block"), blocks.get(1).expect("block"));
        let sightings = Sightings::open(db.clone()).expect("open");
        let peer = PeerId::random();
        for block in [gone, kept] {
            sightings.see(block.cid().multihash(), &peer, &replica(1, &[])).expect("see");
        }
        let elsewhere: Block = Block::hash(crate::cid::Cidv1Spec::default(), b"not here".as_slice().into());
        sightings.see(elsewhere.cid().multihash(), &peer, &replica(1, &[])).expect("see");
        assert!(sightings.of(elsewhere.cid().multihash()).expect("of").is_empty(), "nothing's sighted of what isn't here");
        catalog.collect_all(&[crate::store::owned(gone.cid().multihash()).expect("key")]).expect("collect");
        let count = |block: &Block| -> i64 { db.conn().query_row("SELECT count(*) FROM sightings s JOIN multihashes m ON m.id = s.block WHERE m.multihash = ?1", [block.cid().multihash().to_bytes()], |row| row.get(0)).expect("count") };
        assert_eq!((count(gone), count(kept)), (0, 1), "gone with its block");
        let plan: Vec<String> = db.conn().prepare("EXPLAIN QUERY PLAN SELECT block, label, peer, seen FROM sightings WHERE seen < ?1").expect("plan")
            .query_map([0], |row| row.get(3)).expect("plan").collect::<rusqlite::Result<_>>().expect("plan");
        assert!(plan.iter().all(|step| !step.starts_with("SCAN")), "{plan:?}");
    }

    #[test]
    fn sightings_expire() {
        let db = Db::memory().expect("db");
        let catalog = Catalog::standard(db.clone()).expect("catalog");
        let block = Block::hash(crate::cid::Cidv1Spec::default(), b"seen".as_slice().into());
        catalog.put_block(&block, crate::cid::CidVersion::V1).expect("put");
        let key = block.cid().multihash();
        let peer = PeerId::random();
        let sightings = Sightings::open(db.clone()).expect("open");
        sightings.see(key, &peer, &replica(1, &["volume:1", "disk:x"])).expect("see");
        assert_eq!(sightings.of(key).expect("of"), [(peer, replica(1, &["volume:1", "disk:x"]))]);
        sightings.unsee(key, &peer).expect("unsee");
        assert!(sightings.of(key).expect("of").is_empty());
        sightings.see(key, &peer, &replica(1, &[])).expect("see");
        let stale = Sightings::open(db).expect("open").with_ttl(Duration::ZERO);
        // Seen this second is still believed for this second; a negative
        // age isn't possible, so look back from a moment on
        std::thread::sleep(Duration::from_millis(1100));
        assert!(stale.of(key).expect("of").is_empty());
        assert_eq!(stale.expire().expect("expire"), 1);
        assert_eq!(sightings.of(key).expect("of"), []);
    }
}
