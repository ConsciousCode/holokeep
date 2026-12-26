//! Wanting blocks from other nodes: `/holokeep/blocks/1.0.0`.
//!
//! A want names multihashes; the answer carries those the peer could read,
//! each under the CID it was put with, so the asker learns its codec too,
//! and names those it doesn't have. What it leaves out of both, to keep an
//! answer to a few megabytes, is asked again.
//!
//! A fetch walks a DAG from its root: what's here is read here, for its
//! links (a raw block has none, so it's only looked for, never read), and
//! what isn't is wanted. Each multihash is asked of one connected member
//! at a time, the one it'd come soonest from: the nearest, by the round
//! trip measured to it, counting what it's already been asked for, so a
//! large DAG's load is spread as they're near. One without it passes it to
//! the next; one no member has is missing. Every block is verified against its CID
//! before it's kept, whoever sent it.
//!
//! A whole file's CID, as DASL and `ATproto` name files, is no block anyone
//! can send, files being chunked. A member without such a block that
//! knows what it's the same as, through the UnixFS lens, sends the
//! `same` claims saying so beside its not having it; the asker keeps
//! them, and if they count, fetches the layout they name instead, each
//! block checked as it comes. Whoever reads the whole file checks it
//! against the whole CID once it's read (see `export::cat`).
//!
//! In a small mesh, asking members in turn is enough; Kademlia provider
//! records are for when it isn't.

use std::collections::{BTreeMap, HashMap, HashSet};

use libp2p::PeerId;
use libp2p::request_response::OutboundRequestId;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use crate::block::{Block, IDENTITY};
use crate::cid::{AnyCid, BaseCid, Cid, CidRef, Cidv1, RAW_CODEC};
use crate::claim::Claim;
use crate::export::Fetch as _;
use crate::model::Link;
use crate::multihash::Multihash;
use crate::store::{BlockIndex, BlockSource, Catalog, Replica};

use super::durability::Sightings;

use super::mesh::Result;

pub const PROTOCOL: libp2p::StreamProtocol = libp2p::StreamProtocol::new("/holokeep/blocks/1.0.0");

/// The most multihashes in one want.
const BATCH: usize = 64;

/// About the most block data in one answer, which always carries at least
/// one block if it can, however large.
const BUDGET: usize = 4 << 20;

/// Blocks wanted, by multihash.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Want {
    want: Vec<ByteBuf>,
    /// Whose these are wanted for, by the user's key CID: omitted by older
    /// builds, for the user the mesh was for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<ByteBuf>,
}

super::hosts::for_user!(Want);

impl Want {
    /// A want of these blocks, as a thin client asks: at most a batch's
    /// worth, the rest left out.
    pub fn of(blocks: &[Link]) -> Self {
        Self { want: blocks.iter().take(BATCH).map(|cid| ByteBuf::from(cid.multihash().to_bytes())).collect(), user: None }
    }
}

/// An answer to a want: blocks as (CID, bytes), and the multihashes of
/// those the peer doesn't have.
///
/// With them, the copies the peer holds of each block, so the asker knows
/// where else it lives, and the `same` claims saying what whole files it
/// doesn't have as blocks are the same as.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Blocks {
    #[serde(rename = "blocks")]
    found: Vec<(ByteBuf, ByteBuf)>,
    missing: Vec<ByteBuf>,
    #[serde(default)]
    copies: Vec<Vec<Replica>>,
    /// Claims as (CID, bytes): omitted by older builds, and when there are
    /// none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    said: Vec<(ByteBuf, ByteBuf)>,
}

impl Blocks {
    /// The multihashes of the blocks it carries.
    /// What wasn't here to serve, by CIDs of no codec in particular, as
    /// fetching blocks alone needs none: theirs come with them.
    pub fn missing(&self) -> Vec<Link> {
        self.missing.iter().filter_map(|key| Some(AnyCid::V1(Cidv1::new(RAW_CODEC, Multihash::decode(key).ok()?)))).collect()
    }

    /// The blocks it carries, as (CID, bytes), unverified.
    pub fn found(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.found.iter().map(|(cid, data)| (cid.as_slice(), data.as_slice()))
    }

    pub fn served(&self) -> Vec<Vec<u8>> {
        self.found.iter().filter_map(|(cid, _)| Some(Link::decode(cid).ok()?.multihash().to_bytes())).collect()
    }

    /// As served to a guest: the copies held here are no concern of a
    /// machine that doesn't host whose they are.
    #[must_use]
    pub fn without_copies(mut self) -> Self {
        self.copies.clear();
        self
    }
}

/// Whether a layout here links to a block itself: as a file of one chunk's
/// does, whose whole file's CID is its leaf's, so that block's what's
/// wanted, not the layout.
fn links_to(catalog: &Catalog, layout: &Link, block: &Link) -> bool {
    let Ok(Some(node)) = catalog.get_block(layout) else {
        return false;
    };
    let key = block.multihash().to_bytes();
    crate::links::links(layout.codec(), node.data()).unwrap_or_default().iter().any(|link| link.multihash().to_bytes() == key)
}

/// Answer a want from what the catalog can read.
pub fn answer(catalog: &Catalog, want: &Want) -> Blocks {
    let mut answer = Blocks::default();
    let mut size = 0usize;
    for key in &want.want {
        let Ok(multihash) = Multihash::decode(key) else {
            answer.missing.push(key.clone());
            continue;
        };
        // Another account's is as good as not here
        let read = catalog.visible(multihash.as_ref()).and_then(|visible| visible.then(|| catalog.get(multihash.as_ref())).transpose().map(Option::flatten));
        if let Err(e) = &read {
            eprintln!("a want for {} is answered missing, as it couldn't be read: {e}", AnyCid::V1(Cidv1::new(RAW_CODEC, multihash.clone())));
        }
        let Ok(Some(data)) = read else {
            // A whole file's, perhaps, which is said to be the same as a
            // layout of it
            say_same_file(catalog, &AnyCid::V1(Cidv1::new(RAW_CODEC, multihash)), &mut answer.said);
            answer.missing.push(key.clone());
            continue;
        };
        if !answer.found.is_empty() && size.saturating_add(data.len()) > BUDGET {
            // Left out, to be asked again
            continue;
        }
        size = size.saturating_add(data.len());
        let cid = catalog.cids(multihash.as_ref()).ok().and_then(|cids| cids.into_iter().next());
        answer.copies.push(catalog.replicas(multihash.as_ref()).unwrap_or_default());
        let cid = cid.unwrap_or_else(|| AnyCid::V1(Cidv1::new(RAW_CODEC, multihash)));
        answer.found.push((ByteBuf::from(cid.to_bytes()), ByteBuf::from(data)));
    }
    answer
}

/// Add to what's said the same claims saying what a whole file's CID is
/// the same as, with their signatures and tombs, and theirs, without
/// which they're not what they say (see `structure::backrefs`).
fn say_same_file(catalog: &Catalog, whole: &Link, said: &mut Vec<(ByteBuf, ByteBuf)>) {
    let Ok(claims) = catalog.saying_same_file(whole) else {
        return;
    };
    if claims.is_empty() {
        return;
    }
    let keys: Vec<Vec<u8>> = claims.iter().map(|claim| claim.cid().multihash().to_bytes()).collect();
    let about = super::structure::backrefs(catalog, keys.iter().map(Vec::as_slice)).unwrap_or_default();
    let about = about.iter().filter_map(|cid| catalog.get_block(cid).ok().flatten());
    for block in claims.into_iter().chain(about) {
        let cid = ByteBuf::from(block.cid().to_bytes());
        if !said.iter().any(|(saying, _)| *saying == cid) {
            said.push((cid, ByteBuf::from(block.data().to_vec())));
        }
    }
}

/// An answer to a want refused, as from an account whose user the asker
/// doesn't host: none of it's here.
pub fn refuse(want: &Want) -> Blocks {
    Blocks { missing: want.want.clone(), ..Blocks::default() }
}

/// How long a member may take to answer a want before that's logged.
const SLOW_ANSWER: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a member's given to answer a want.
///
/// And how long one that left a want unanswered, as when its connection
/// dropped, is waited for to be heard from again before it's asked again,
/// when no other has what was asked.
pub const ANSWER: std::time::Duration = std::time::Duration::from_mins(1);

/// A block being wanted: its CID, and the members which hadn't got it.
type Wanted = (Link, Vec<PeerId>);

/// A member to ask, and the round trip to it, in microseconds.
pub type Near = (PeerId, u64);

/// Blocks to ask of one member, by multihash bytes.
type Batch = BTreeMap<Vec<u8>, Wanted>;

/// Fetching the DAG under a root.
pub struct Fetch {
    /// Blocks to look for here first.
    queue: Vec<Link>,
    /// Blocks to ask for, by multihash bytes.
    wanted: Batch,
    /// Wants sent: to whom, and what each asked for.
    inflight: HashMap<OutboundRequestId, (PeerId, Batch)>,
    /// When each want was sent, to say which members are slow to answer.
    sent_at: HashMap<OutboundRequestId, std::time::Instant>,
    seen: HashSet<Vec<u8>>,
    fetched: usize,
    missing: Vec<Link>,
    /// Whether to follow links, fetching whole DAGs, or just the blocks.
    deep: bool,
    /// Whether what was first queued is yet to be looked up as whole
    /// files' CIDs, said to be the same as layouts here.
    roots: bool,
    /// Members which left a want unanswered, since when, till they're
    /// heard from again (`back`).
    gone: HashMap<PeerId, std::time::Instant>,
    /// Blocks a member left unanswered, by it, which it's asked again once,
    /// by multihash bytes.
    retried: HashSet<(PeerId, Vec<u8>)>,
}

impl Fetch {
    /// Fetch the DAG under a root.
    pub fn new(root: Link) -> Self {
        Self::of(vec![root], true)
    }

    /// Fetch just these blocks, not what they link to: what a reader
    /// needs next, without the rest of a DAG it may never read.
    pub fn blocks(blocks: Vec<Link>) -> Self {
        Self::of(blocks, false)
    }

    fn of(queue: Vec<Link>, deep: bool) -> Self {
        Self { queue, wanted: BTreeMap::new(), inflight: HashMap::new(), sent_at: HashMap::new(), seen: HashSet::new(), fetched: 0, missing: Vec::new(), deep, roots: true, gone: HashMap::new(), retried: HashSet::new() }
    }

    /// Look at what's queued here, then say what to ask of whom: batches
    /// of multihashes for members. Each is passed to `sent` once it is.
    pub fn plan(&mut self, catalog: &Catalog, peers: &[Near]) -> Result<Vec<(PeerId, Batch)>> {
        let now = std::time::Instant::now();
        // A whole file's CID is fetched as a layout of it, if it's said to
        // be the same as one here. Only those first queued may be: what
        // they link to is of a layout already.
        if std::mem::take(&mut self.roots) {
            for link in &mut self.queue {
                if let Some(layout) = catalog.same_file(link)?
                    && !links_to(catalog, &layout, link)
                {
                    *link = layout;
                }
            }
        }
        while let Some(link) = self.queue.pop() {
            let key = link.multihash().to_bytes();
            if link.hashcode() == IDENTITY || !self.seen.insert(key.clone()) {
                continue;
            }
            if catalog.has(link.multihash())? {
                if link.codec() == RAW_CODEC || !self.deep {
                    continue;
                }
                // Here, unless it's only on a volume that isn't attached
                if let Ok(Some(block)) = catalog.get_block(&link) {
                    self.queue.extend(crate::links::links(link.codec(), block.data()).unwrap_or_default());
                    continue;
                }
            }
            self.wanted.insert(key, (link, Vec::new()));
        }
        // How much each is asked for already
        let mut asked: HashMap<PeerId, u64> = HashMap::new();
        for (peer, batch) in self.inflight.values() {
            let asked = asked.entry(*peer).or_default();
            *asked = asked.saturating_add(u64::try_from(batch.len()).unwrap_or(u64::MAX));
        }
        let mut batches: BTreeMap<PeerId, Batch> = BTreeMap::new();
        let mut gone: Vec<(Link, Vec<PeerId>)> = Vec::new();
        let mut waiting = Batch::new();
        for (key, (link, without)) in std::mem::take(&mut self.wanted) {
            // Of those as near, a different one first for each block
            let start = key.last().copied().map_or(0, usize::from).checked_rem(peers.len()).unwrap_or_default();
            let (before, from) = peers.split_at_checked(start).unwrap_or((peers, &[]));
            let awaited = |peer: &PeerId| self.gone.get(peer).is_some_and(|since| now.saturating_duration_since(*since) < ANSWER);
            let soonest = from.iter().chain(before)
                .filter(|(peer, _)| !without.contains(peer) && !awaited(peer))
                .min_by_key(|(peer, trip)| trip.max(&1).saturating_mul(asked.get(peer).copied().unwrap_or_default().saturating_add(1)));
            let Some(&(peer, _)) = soonest else {
                // One that left it unanswered may be back yet, to ask again
                if self.gone.keys().any(|peer| !without.contains(peer) && awaited(peer)) {
                    waiting.insert(key, (link, without));
                } else {
                    gone.push((link, without));
                }
                continue;
            };
            let asked = asked.entry(peer).or_default();
            *asked = asked.saturating_add(1);
            batches.entry(peer).or_default().insert(key, (link, without));
        }
        if let Some((first, without)) = gone.first() {
            let names = |peers: &mut dyn Iterator<Item = &PeerId>| peers.map(ToString::to_string).collect::<Vec<_>>().join(", ");
            eprintln!("no member asked has {} blocks, such as {first}: it was asked of {}, of the members {}", gone.len(), names(&mut without.iter()), names(&mut peers.iter().map(|(peer, _)| peer)));
        }
        self.missing.extend(gone.into_iter().map(|(link, _)| link));
        self.wanted.extend(waiting);
        let mut plan = Vec::new();
        for (peer, mut batch) in batches {
            while !batch.is_empty() {
                let rest = batch.keys().nth(BATCH).cloned().map(|key| batch.split_off(&key)).unwrap_or_default();
                plan.push((peer, std::mem::replace(&mut batch, rest)));
            }
        }
        Ok(plan)
    }

    /// The want for a batch.
    pub fn want(batch: &Batch) -> Want {
        Want { want: batch.keys().cloned().map(ByteBuf::from).collect(), user: None }
    }

    pub fn sent(&mut self, request: OutboundRequestId, peer: PeerId, batch: Batch) {
        self.inflight.insert(request, (peer, batch));
        self.sent_at.insert(request, std::time::Instant::now());
    }

    pub fn asked(&self, request: OutboundRequestId) -> bool {
        self.inflight.contains_key(&request)
    }

    /// Keep what a member sent, if it's what was asked for and its bytes
    /// match its CID, and queue its links.
    /// The sender's copies of what's kept are sighted.
    pub fn received(&mut self, catalog: &Catalog, sightings: &Sightings, peer: &PeerId, request: OutboundRequestId, answer: Blocks) -> Result<()> {
        let Some((_, asked)) = self.inflight.remove(&request) else {
            return Ok(());
        };
        if let Some(sent) = self.sent_at.remove(&request)
            && sent.elapsed() >= SLOW_ANSWER
        {
            eprintln!("{peer} took {} ms to answer a want of {} blocks, {} found", sent.elapsed().as_millis(), asked.len(), answer.found.len());
        }
        self.answered(catalog, sightings, peer, asked, answer)
    }

    /// Keep what a member answered of what it was asked, as `received`.
    fn answered(&mut self, catalog: &Catalog, sightings: &Sightings, peer: &PeerId, mut asked: Batch, answer: Blocks) -> Result<()> {
        self.gone.remove(peer);
        let mut copies = answer.copies.into_iter();
        let mut failed = None;
        let said = Self::keep_said(catalog, &asked, answer.said).unwrap_or_else(|e| {
            failed = Some(e);
            false
        });
        for (cid, data) in answer.found {
            let theirs = copies.next().unwrap_or_default();
            let Ok(link) = Link::decode(&cid) else {
                continue;
            };
            let key = link.multihash().to_bytes();
            let Some((_, mut without)) = asked.remove(&key) else {
                continue;
            };
            let Ok(block) = Block::verify(link.clone().into(), data.into_vec().into_boxed_slice()) else {
                // Wrong bytes: ask someone else
                eprintln!("{peer} sent bytes that aren't {link}");
                without.push(*peer);
                self.wanted.insert(key, (link, without));
                continue;
            };
            // What can't be kept yet is wanted still, as is the rest of the
            // answer, there being no use in waiting for each in turn
            if let Err(e) = catalog.put_block(&block, link.version()) {
                asked.insert(key, (link, without));
                failed = Some(e.into());
                break;
            }
            if link.hashcode() != IDENTITY {
                for replica in &theirs {
                    if let Err(e) = sightings.see(link.multihash(), peer, replica) {
                        failed = Some(e);
                    }
                }
            }
            self.fetched = self.fetched.saturating_add(1);
            if link.codec() != RAW_CODEC && self.deep {
                self.queue.extend(crate::links::links(link.codec(), block.data()).unwrap_or_default());
            }
        }
        for key in answer.missing {
            if let Some((link, mut without)) = asked.remove(key.as_slice()) {
                // Not a block, but a whole file's, said to be the same as a
                // layout, which is fetched instead
                if said
                    && let Some(layout) = catalog.same_file(&link)?
                    && !links_to(catalog, &layout, &link)
                {
                    self.queue.push(layout);
                    continue;
                }
                without.push(*peer);
                self.wanted.insert(key.into_vec(), (link, without));
            }
        }
        // Left out to keep the answer small: the same member again
        self.wanted.extend(asked);
        failed.map_or(Ok(()), Err)
    }

    /// Keep the `same` claims an answer carries which name, through the
    /// UnixFS lens, what was asked for, and the claims about them, however
    /// deep: their signatures and tombs. Nothing else is. Whether any
    /// were. They're kept whoever signed them, but count only if a key
    /// that counts here did.
    fn keep_said(catalog: &Catalog, asked: &Batch, said: Vec<(ByteBuf, ByteBuf)>) -> Result<bool> {
        let mut claims: Vec<(Link, Block, Claim)> = said.into_iter()
            .filter_map(|(cid, data)| {
                let link = Link::decode(&cid).ok()?;
                let block = Block::verify(link.clone().into(), data.into_vec().into_boxed_slice()).ok()?;
                let claim = Claim::parse(block.data())?;
                Some((link, block, claim))
            })
            .collect();
        let mut kept: HashSet<Vec<u8>> = HashSet::new();
        loop {
            let (keep, rest): (Vec<_>, Vec<_>) = claims.into_iter().partition(|(_, _, claim)| match claim {
                Claim::Same(same) => same.lens() == Some(crate::same::UNIXFS)
                    && same.target().iter().any(|target| asked.contains_key(&target.multihash().to_bytes())),
                claim @ (Claim::Sign(_) | Claim::Tomb(_)) => claim.target().iter().any(|target| kept.contains(&target.multihash().to_bytes())),
                _ => false,
            });
            claims = rest;
            if keep.is_empty() {
                break;
            }
            for (link, block, _) in keep {
                catalog.put_block(&block, link.version())?;
                kept.insert(link.multihash().to_bytes());
            }
        }
        Ok(!kept.is_empty())
    }

    /// A member that left a want unanswered is heard from again, connected
    /// once more or answering a ping: it's asked again. Whether it was
    /// waited for.
    pub fn back(&mut self, peer: &PeerId) -> bool {
        self.gone.remove(peer).is_some()
    }

    /// A want which got no answer: see `unanswered`.
    pub fn failed(&mut self, request: OutboundRequestId) {
        let sent = self.sent_at.remove(&request);
        if let Some((peer, batch)) = self.inflight.remove(&request) {
            if let Some(sent) = sent {
                eprintln!("a want of {} blocks went unanswered by {peer} after {} ms", batch.len(), sent.elapsed().as_millis());
            }
            self.unanswered(peer, batch, std::time::Instant::now());
        }
    }

    /// A member left a want unanswered, as when its connection dropped,
    /// which says nothing of what it has: what was asked is asked again,
    /// of another, or of it once it's heard from again (`back`), or it's
    /// been waited for a while. Left unanswered again, it's asked of it no
    /// more.
    fn unanswered(&mut self, peer: PeerId, batch: Batch, now: std::time::Instant) {
        self.gone.entry(peer).or_insert(now);
        for (key, (link, mut without)) in batch {
            if !self.retried.insert((peer, key.clone())) {
                without.push(peer);
            }
            self.wanted.insert(key, (link, without));
        }
    }

    pub fn done(&self) -> bool {
        self.queue.is_empty() && self.wanted.is_empty() && self.inflight.is_empty()
    }

    /// How many blocks were fetched, and those no member had.
    pub fn outcome(self) -> (usize, Vec<Link>) {
        (self.fetched, self.missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cid::Cidv1Spec;

    fn raw(data: &[u8]) -> Link {
        AnyCid::V1(Block::hash(Cidv1Spec::default(), data.into()).cid().clone())
    }

    /// Whom a fetch of these blocks asks, and for how many each.
    fn asks(fetch: &mut Fetch, catalog: &Catalog, peers: &[Near]) -> BTreeMap<PeerId, usize> {
        let mut asks: BTreeMap<PeerId, usize> = BTreeMap::new();
        for (peer, batch) in fetch.plan(catalog, peers).expect("plan") {
            let count = asks.entry(peer).or_default();
            *count = count.saturating_add(batch.len());
        }
        asks
    }

    /// A block's asked for of the nearest member, whichever it is, not of
    /// one over the internet when one in the house may have it; and many
    /// are spread as near as each is.
    #[test]
    fn the_nearest_is_asked_first_and_the_rest_by_how_near() {
        let dir = tempfile::tempdir().expect("dir");
        let catalog = Catalog::open_repo(dir.path()).expect("catalog");
        let [near, nearer, far] = [(); 3].map(|()| PeerId::random());
        let mut peers = vec![(near, 3_000), (nearer, 2_000), (far, 48_000)];
        peers.sort();
        for i in 0..16u8 {
            let mut fetch = Fetch::blocks(vec![raw(&[i])]);
            assert_eq!(asks(&mut fetch, &catalog, &peers), [(nearer, 1)].into());
        }
        let many: Vec<Link> = (0..250u8).map(|i| raw(&[i])).collect();
        let spread = asks(&mut Fetch::blocks(many.clone()), &catalog, &peers);
        let of = |peer: &PeerId| spread.get(peer).copied().unwrap_or_default();
        assert_eq!(of(&near).saturating_add(of(&nearer)).saturating_add(of(&far)), 250);
        assert!(of(&nearer) > of(&near) && of(&near) > 80 && (1..10).contains(&of(&far)), "{spread:?}");
        // None measured yet: evenly, as before any was
        let peers: Vec<Near> = peers.into_iter().map(|(peer, _)| (peer, 1)).collect();
        let spread = asks(&mut Fetch::blocks(many), &catalog, &peers);
        assert!(spread.len() == 3 && spread.values().all(|&count| count > 80), "{spread:?}");
    }

    /// A member that leaves a want unanswered, as when its connection
    /// drops, isn't taken not to have what was asked: the only one with
    /// it, it's waited for, and asked again once it's heard from. Left
    /// unanswered twice, it's given up on; not heard from in time, it's
    /// asked again anyway.
    #[test]
    fn a_member_whose_connection_dropped_is_asked_again_once_it_s_back() {
        let dir = tempfile::tempdir().expect("dir");
        let catalog = Catalog::open_repo(dir.path()).expect("catalog");
        let (holder, other) = (PeerId::random(), PeerId::random());
        let block = raw(b"only the holder has it");
        let mut fetch = Fetch::blocks(vec![block.clone()]);
        let mut plan = fetch.plan(&catalog, &[(holder, 1)]).expect("plan");
        let (_, batch) = plan.pop().expect("asked of the holder");
        fetch.unanswered(holder, batch, std::time::Instant::now());
        // Away, with another that hasn't it: waited for
        let mut other_said = fetch.plan(&catalog, &[(other, 1)]).expect("plan");
        let (_, batch) = other_said.pop().expect("asked of the other");
        let sightings = Sightings::open(catalog.db().clone()).expect("sightings");
        let missing = Blocks { missing: batch.keys().cloned().map(ByteBuf::from).collect(), ..Blocks::default() };
        fetch.answered(&catalog, &sightings, &other, batch, missing).expect("answered");
        assert!(fetch.plan(&catalog, &[]).expect("plan").is_empty() && !fetch.done(), "the holder's waited for");
        // Connected still, as a dropped connection seems a while, it's not
        // asked again till it's heard from
        assert!(fetch.plan(&catalog, &[(holder, 1), (other, 1)]).expect("plan").is_empty() && !fetch.done(), "not asked till it's back");
        assert!(fetch.back(&holder));
        let mut again = fetch.plan(&catalog, &[(holder, 1), (other, 1)]).expect("plan");
        let (to, batch) = again.pop().expect("asked again");
        assert_eq!(to, holder);
        // Unanswered again: given up on
        fetch.unanswered(holder, batch, std::time::Instant::now());
        assert!(fetch.plan(&catalog, &[(holder, 1), (other, 1)]).expect("plan").is_empty() && fetch.done());
        assert_eq!(fetch.outcome().1, vec![block.clone()]);
        // Not heard from in time: asked again if it's there, or given up on
        let mut fetch = Fetch::blocks(vec![block.clone()]);
        let (_, batch) = fetch.plan(&catalog, &[(holder, 1)]).expect("plan").pop().expect("asked");
        fetch.unanswered(holder, batch, std::time::Instant::now().checked_sub(ANSWER).expect("a while ago"));
        assert_eq!(fetch.plan(&catalog, &[(holder, 1)]).expect("plan").pop().map(|(to, _)| to), Some(holder));
        let mut fetch = Fetch::blocks(vec![block.clone()]);
        let (_, batch) = fetch.plan(&catalog, &[(holder, 1)]).expect("plan").pop().expect("asked");
        fetch.unanswered(holder, batch, std::time::Instant::now().checked_sub(ANSWER).expect("a while ago"));
        assert!(fetch.plan(&catalog, &[]).expect("plan").is_empty() && fetch.done());
        assert_eq!(fetch.outcome().1, [block]);
    }
}
