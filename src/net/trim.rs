//! Letting go of copies here once they're worth less than the space
//! they take, without the mesh losing anything for it:
//! `/holokeep/trim/1.0.0` and `/holokeep/dropped/1.0.0`.
//!
//! This is collecting surplus, not garbage: nothing is deleted from the
//! mesh, only copies here, or handed to a member they're worth more to.
//! Which blocks should live at all is for claims to say (keeps and
//! tombs).
//!
//! A copy here is worth what it adds to its block's copies, counted by
//! volume and by node, weighed as `balance` says, and what it's used here
//! (`store::uses`), which doesn't fall however many copies there are, so
//! what's used is kept as a cache. Space costs the odds of the
//! filesystem it's on being full, the copy included (see `store::room`);
//! one worth less than its space is let go of, or moved to another
//! volume of this node's where it's worth its space, no copy added.
//! So there's no line at which trimming starts: as a node fills, the
//! copies past what blocks want go first, then more, but never the last
//! copy of anything. A second copy here, on another of this node's
//! volumes, is weighed apart, by what it adds to the volumes alone, and
//! let go of without asking anyone once it's worth less than its space,
//! since the node keeps its other.
//!
//! A share of the capacity, `cooperative`, is the public's: what Amino's
//! peers ask for (see the wiki's "Cooperation"). A leaf whose copy here
//! isn't worth its space to this node and its mesh is held for the
//! public instead while its lease holds and what's served of it
//! (`store::uses`) is worth what the public's share costs, `P/(B − P)`,
//! `P` what's held for it and `B` the share; the node's own copies are
//! weighed as if what's the public's weren't there, `(S − P)/(C − S)`.
//! So the public's held within its share, the node's own copies use
//! whatever it leaves, and neither can fill the capacity. Trim marks what
//! it finds held for the public, so `P` is summed, not weighed again. A
//! leaf no account here keeps or holds, here only as the public's asked
//! for it, is the public's alone: worth nothing to the mesh, never
//! handed off, and let go of when it's not worth the public's share.
//!
//! A leaf (structure stays, being small and what's queried) whose copy
//! here is worth less than its space, by the copies elsewhere as
//! sighted, is a candidate. Sightings may be wrong, so before letting go
//! the node asks every connected member what it holds of the candidates,
//! now: an *intent*. Each answers with its copies, a *grant*, and only
//! what's still worth less by those answers goes. Two nodes may mean to
//! let go of the same block at once; a member which is itself about to
//! let go of a block refuses an intent for it unless the asker is ranked
//! below it, by the same rendezvous hashing which ranks holders, and if
//! so gives way: the lowest-ranked lets go first, so both never do.
//!
//! When trimming of itself, a candidate a member would value more than
//! its space costs it is *handed off* rather than dropped: a grant says
//! where its member would keep a block and how full it is, as an
//! advert's answer does, and the block is pushed to the member chosen as
//! an audit chooses, one holding none, and goes once that member's said
//! it kept it, so there are as many copies as before: blocks move to
//! emptier members whole, and a last copy moves rather than going.
//!
//! A copy of what's pinned on this machine, by a pin it holds, is never a
//! candidate: it's held whatever space costs (see `pin`).
//!
//! What's let go of is told to every member, which forget their sightings
//! of it, and audit it soon if they hold it: while who's connected doesn't
//! change, a node's sightings of the others needn't expire, since anything
//! they let go of they'd have said.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use libp2p::request_response::OutboundRequestId;
use libp2p::{PeerId, StreamProtocol};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use crate::multihash::Multihash;
use crate::balance::{Counts, Scales, Worth};
use crate::store::uses::Values;
use crate::store::{BlockIndex as _, Catalog, Offer, Replica};

use super::durability::{Kept, Sightings, choose, counts, offered, score};
use super::mesh::Result;

pub const PROTOCOL: StreamProtocol = StreamProtocol::new("/holokeep/trim/1.0.0");
pub const DROPPED: StreamProtocol = StreamProtocol::new("/holokeep/dropped/1.0.0");

/// The longest a trim waits for the next: what a trim that let go of
/// nothing waits.
pub const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// How long to wait for the next trim, after one that took `took`.
///
/// A trim gets as much of the loop's time as the share of what it looked
/// at that it let go of or moved. One that let go of everything goes again at
/// once, as more's likely to go; one that let go of 3 of 100 waits 32
/// times as long as it ran, what it looked at being a fair guess at the
/// next; and none waits longer than `LONGEST_PAUSE`. The time includes
/// waiting on members, which takes none of the loop's, so this errs
/// toward waiting.
pub fn pause(report: &Report, took: Duration) -> Duration {
    let done = report.dropped.saturating_add(report.moved).saturating_add(report.seconds);
    let (Ok(done), Ok(considered)) = (u128::try_from(done), u128::try_from(report.considered)) else {
        return LONGEST_PAUSE;
    };
    let Some(nanos) = took.as_nanos().saturating_mul(considered.saturating_sub(done)).checked_div(done) else {
        return LONGEST_PAUSE;
    };
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX)).min(LONGEST_PAUSE)
}

/// The most blocks in one intent.
pub const BATCH: usize = 512;

/// About the most block data one trim hands off: it's held in memory to
/// push, and a trim which freed space is soon followed by another.
const HANDING: u64 = 64 << 20;

/// Blocks a node means to let go of.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Intent {
    keys: Vec<ByteBuf>,
    /// Whose blocks these are, as `Want`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<ByteBuf>,
}

super::hosts::for_user!(Intent);

/// An answer to an intent: the copies held here of what it names, what
/// this node means to let go of first, and where it would keep a block
/// handed to it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Grant {
    held: Vec<(ByteBuf, Vec<Replica>)>,
    refused: Vec<ByteBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offer: Option<Offer>,
}

impl Grant {
    /// Where the member would keep a block, and how full it is.
    pub const fn offer(&self) -> Option<&Offer> {
        self.offer.as_ref()
    }

    /// Say nothing of holding whichever blocks these are.
    pub fn withhold(&mut self, mut withheld: impl FnMut(&[u8]) -> bool) {
        self.held.retain(|(key, _)| !withheld(key));
    }
}

/// Blocks a node has let go of.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Dropped {
    keys: Vec<ByteBuf>,
}

impl Dropped {
    pub fn keys(&self) -> impl Iterator<Item = Multihash> + '_ {
        self.keys.iter().filter_map(|key| <Multihash>::decode(key).ok())
    }
}

/// An acknowledgement.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ack {}

/// Whether `a` lets go of a block before `b`: the lower ranked first.
pub fn drops_before(key: &[u8], a: &PeerId, b: &PeerId) -> bool {
    score(key, a, 1.0) < score(key, b, 1.0)
}

/// What a trim did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Blocks whose copies here might go.
    pub considered: usize,
    /// Blocks let go of.
    pub dropped: usize,
    /// Of those, the blocks handed to a member first.
    pub handed: usize,
    /// Bytes freed.
    pub freed: u64,
    /// Leaves looked at that were held for the public instead.
    pub public: usize,
    /// Leaves moved to a volume of this node's they're worth more on.
    pub moved: usize,
    /// Second copies here let go of, the node keeping its other.
    pub seconds: usize,
}

/// A block this node means to let go of.
#[derive(Debug)]
struct Candidate {
    /// Its copies in the repo's own volumes, which would go.
    mine: Vec<Replica>,
    /// Its copies here on volumes which aren't the repo's own, which stay.
    staying: Vec<Replica>,
    /// Copies members have said they hold, now.
    granted: BTreeMap<PeerId, Vec<Replica>>,
    /// A member lets go of it first.
    refused: bool,
    /// What its copies are worth, or None if it's the public's alone.
    worth: Option<Worth>,
    /// What space costs its copies here, on the volumes they're on.
    cost: f64,
    /// What it's used here, `ℓ`, and served the public.
    used: Values,
    /// The member it's handed to, and how many copies there were before,
    /// which there must be once that member's kept it.
    to: Option<(PeerId, Counts)>,
}

impl Candidate {
    const fn new(mine: Vec<Replica>, staying: Vec<Replica>, worth: Option<Worth>, cost: f64, used: Values) -> Self {
        Self { mine, staying, granted: BTreeMap::new(), refused: false, worth, cost, used, to: None }
    }

    /// What space costs it here, its own copies' and the public's share.
    const fn costs(&self, public: f64) -> Costs {
        Costs { own: self.cost, public }
    }

    /// What the copies here are worth to this node: what they add to its
    /// copies, and what it's used here.
    fn value(&self) -> f64 {
        self.worth.map_or(0.0, |worth| worth.adds(self.without(), self.now())) + self.used.here
    }

    /// How many copies there are with those here: this node's, and
    /// members' as they've said.
    fn now(&self) -> Counts {
        let here: Vec<Replica> = self.mine.iter().chain(&self.staying).cloned().collect();
        counts(std::iter::once(here.as_slice()).chain(self.granted.values().map(Vec::as_slice)))
    }

    /// How many there would be without them: this node's still, if it
    /// holds one on a volume that stays.
    fn without(&self) -> Counts {
        counts(std::iter::once(self.staying.as_slice()).chain(self.granted.values().map(Vec::as_slice)))
    }

    /// Whether the copies here are worth their space to this node, `cost`:
    /// what they add to its copies, and what it's used here.
    fn own(&self, cost: f64) -> bool {
        self.value() >= cost
    }

    /// Whether it's held for the public, not being worth its space to this
    /// node: leased, and served as much as the public's share costs.
    fn public(&self, costs: Costs) -> bool {
        !self.own(costs.own) && self.used.leased && self.used.served >= costs.public
    }

    /// Whether the copies here go: worth their space to neither.
    fn goes(&self, costs: Costs) -> bool {
        !self.own(costs.own) && !self.public(costs)
    }

    /// Whether it can go now: another copy's left, or it's the public's
    /// alone, which no one's to lose.
    fn spare(&self) -> bool {
        self.without().volumes > 0 || self.worth.is_none()
    }

    /// Whether what's left would be as many copies as `copies`, of each
    /// count.
    fn enough(&self, copies: Counts) -> bool {
        self.without().covers(copies)
    }
}

/// Let go of a second copy of a block here, of those on this node's own
/// volumes, `mine`, if the dearest is worth less than its space: what it
/// adds to the volumes holding the block, the node holding another. Its
/// replica goes from `mine`. Returns whether it went.
fn thin(catalog: &Catalog, key: crate::store::Key<'_>, mine: &mut Vec<Replica>, staying: &[Replica], sighted: &BTreeMap<PeerId, Vec<Replica>>, worth: Option<Worth>) -> Result<bool> {
    thin_except(catalog, key, mine, staying, sighted, worth, None)
}

/// As `thin`, never letting go of the copy on the volume `kept` labels.
fn thin_except(catalog: &Catalog, key: crate::store::Key<'_>, mine: &mut Vec<Replica>, staying: &[Replica], sighted: &BTreeMap<PeerId, Vec<Replica>>, worth: Option<Worth>, kept: Option<&[u8]>) -> Result<bool> {
    let Some(worth) = worth.filter(|_| mine.len() > 1) else {
        return Ok(false);
    };
    let mut dearest: Option<(usize, f64)> = None;
    for (i, replica) in mine.iter().enumerate() {
        if Some(replica.label.as_slice()) == kept {
            continue;
        }
        let cost = catalog.copy_cost(std::slice::from_ref(&replica.label))?.unwrap_or_default();
        if dearest.is_none_or(|(_, most)| cost > most) {
            dearest = Some((i, cost));
        }
    }
    let Some((i, cost)) = dearest else {
        return Ok(false);
    };
    let holding = |here: &[Replica]| {
        let here: Vec<Replica> = here.iter().chain(staying).cloned().collect();
        counts(std::iter::once(here.as_slice()).chain(sighted.values().map(Vec::as_slice)))
    };
    let now = holding(mine);
    let others: Vec<Replica> = mine.iter().enumerate().filter(|&(j, _)| j != i).map(|(_, replica)| replica.clone()).collect();
    if worth.adds(holding(&others), now) >= cost {
        return Ok(false);
    }
    let Some(label) = mine.get(i).map(|replica| replica.label.clone()) else {
        return Ok(false);
    };
    if !catalog.drop_on(key, &label)? {
        return Ok(false);
    }
    *mine = others;
    Ok(true)
}

/// Let go of an extra copy here of structure, as `thin` does of a leaf's:
/// the catalog's own copy, its index, stays, and counts as one here.
fn thin_structure(catalog: &Catalog, sightings: &Sightings, peers: &[PeerId], own: &[Vec<u8>], scales: Scales, key: crate::store::Key<'_>) -> Result<bool> {
    if !catalog.structure_here(key)? || !catalog.visible(key)? {
        return Ok(false);
    }
    let index = catalog.index_label();
    let (mut mine, staying): (Vec<Replica>, Vec<Replica>) = catalog.replicas(key)?.into_iter().partition(|replica| own.contains(&replica.label) && Some(&replica.label) != index.as_ref());
    if mine.is_empty() {
        return Ok(false);
    }
    let mut sighted: BTreeMap<PeerId, Vec<Replica>> = BTreeMap::new();
    for (peer, replica) in sightings.of(key)? {
        if peers.contains(&peer) {
            sighted.entry(peer).or_default().push(replica);
        }
    }
    let worth = scales.worth(catalog.copies_target(key, scales.copies)?);
    // `thin` weighs only more than one copy here; the index is one of them
    let index_copy: Vec<Replica> = staying.iter().filter(|replica| Some(&replica.label) == index.as_ref()).cloned().collect();
    let others: Vec<Replica> = staying.into_iter().filter(|replica| Some(&replica.label) != index.as_ref()).collect();
    mine.extend(index_copy.iter().cloned());
    let before = mine.len();
    thin_except(catalog, key, &mut mine, &others, &sighted, Some(worth), index.as_deref())?;
    Ok(mine.len() < before)
}

/// What space costs here: the node's own copies, and the public's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Costs {
    pub own: f64,
    pub public: f64,
}

/// What a trim hands to each member before letting go of it.
pub type Handing = BTreeMap<PeerId, Vec<Multihash>>;

/// Letting go of copies here of some blocks.
pub struct Trim {
    candidates: BTreeMap<Vec<u8>, Candidate>,
    awaiting: HashSet<OutboundRequestId>,
    /// Whether what a member would value more is handed off to it.
    hand_off: bool,
    /// What space costs the public's share here.
    public: f64,
    /// Where each member which answered would keep a block.
    offers: BTreeMap<PeerId, Offer>,
    /// Pushes of what's handed off, unanswered.
    pushing: HashSet<OutboundRequestId>,
    decided: bool,
    report: Report,
}

impl Trim {
    /// Of these blocks, those whose copies here could go and are worth
    /// less than their space costs on the volumes they're on (or
    /// `scales.cost`, if how full they are isn't known), by the copies
    /// elsewhere as sighted, and aren't held for the public, which costs
    /// `public`; `hand_off`, handing them to members they'd be worth more
    /// to. Marks which are held for the public. Returns the trim and the
    /// intents to send every peer.
    pub fn start(catalog: &Catalog, sightings: &Sightings, peers: &[PeerId], scales: Scales, public: f64, hand_off: bool, keys: impl IntoIterator<Item = Multihash>) -> Result<(Self, Vec<Intent>)> {
        let own = catalog.own_labels()?;
        let droppable = catalog.droppable_volumes()?;
        // What can't be handed off or spared may still move here
        let moving = catalog.filesystems()?.len() > 1;
        let mut trim = Self {
            candidates: BTreeMap::new(),
            awaiting: HashSet::new(),
            hand_off,
            public,
            offers: BTreeMap::new(),
            pushing: HashSet::new(),
            decided: false,
            report: Report::default(),
        };
        for key in keys {
            let bytes = key.to_bytes();
            // Spare to this mesh is only spare here if no other account has
            // it
            if trim.candidates.contains_key(&bytes) || catalog.visible_to_others(key.as_ref())? {
                continue;
            }
            // What's pinned here is held whatever space costs (see `pin`)
            if catalog.pinned_here(key.as_ref())? {
                continue;
            }
            if !catalog.can_drop(key.as_ref(), &droppable)? {
                if thin_structure(catalog, sightings, peers, &own, scales, key.as_ref())? {
                    trim.report.seconds = trim.report.seconds.saturating_add(1);
                }
                continue;
            }
            let used = catalog.use_values(key.as_ref())?;
            // What's no one's here but the public's is worth nothing else
            let worth = if catalog.visible(key.as_ref())? {
                Some(scales.worth(catalog.copies_target(key.as_ref(), scales.copies)?))
            } else if used.leased {
                None
            } else {
                continue;
            };
            let mut sighted: BTreeMap<PeerId, Vec<Replica>> = BTreeMap::new();
            for (peer, replica) in sightings.of(key.as_ref())? {
                if peers.contains(&peer) {
                    sighted.entry(peer).or_default().push(replica);
                }
            }
            let (mut mine, staying): (Vec<Replica>, Vec<Replica>) = catalog.replicas(key.as_ref())?.into_iter().partition(|replica| own.contains(&replica.label));
            if worth.is_some() && thin(catalog, key.as_ref(), &mut mine, &staying, &sighted, worth)? {
                trim.report.seconds = trim.report.seconds.saturating_add(1);
            }
            let labels: Vec<Vec<u8>> = mine.iter().map(|replica| replica.label.clone()).collect();
            let cost = catalog.copy_cost(&labels)?.unwrap_or(scales.cost);
            // As sightings have it, till members say
            let mut seen = Candidate::new(mine, staying.clone(), worth, cost, used);
            seen.granted = sighted;
            let costs = seen.costs(public);
            let public = seen.public(costs);
            catalog.mark_public(key.as_ref(), public)?;
            trim.report.public = trim.report.public.saturating_add(usize::from(public));
            if seen.goes(costs) && (hand_off || moving || seen.spare()) {
                seen.granted = BTreeMap::new();
                trim.candidates.insert(bytes, seen);
            }
        }
        trim.report.considered = trim.candidates.len();
        let keys: Vec<ByteBuf> = trim.candidates.keys().cloned().map(ByteBuf::from).collect();
        let intents = keys.chunks(BATCH).map(|keys| Intent { keys: keys.to_vec(), user: None }).collect();
        Ok((trim, intents))
    }

    pub fn sent(&mut self, request: OutboundRequestId) {
        self.awaiting.insert(request);
    }

    pub fn asked(&self, request: OutboundRequestId) -> bool {
        self.awaiting.contains(&request)
    }

    /// Whether this means to let go of a block.
    pub fn means(&self, key: &[u8]) -> bool {
        self.candidates.get(key).is_some_and(|candidate| !candidate.refused)
    }

    /// Give way to a member letting go of a block first.
    pub fn give_way(&mut self, key: &[u8]) {
        if let Some(candidate) = self.candidates.get_mut(key) {
            candidate.refused = true;
        }
    }

    /// Take in a member's grant.
    pub fn granted(&mut self, request: OutboundRequestId, peer: PeerId, grant: Grant) {
        if !self.awaiting.remove(&request) {
            return;
        }
        for (key, replicas) in grant.held {
            if let Some(candidate) = self.candidates.get_mut(key.as_slice()) {
                candidate.granted.insert(peer, replicas);
            }
        }
        for key in grant.refused {
            self.give_way(&key);
        }
        if let Some(offer) = grant.offer {
            self.offers.insert(peer, offer);
        }
    }

    /// A member which didn't answer: its copies aren't counted.
    pub fn failed(&mut self, request: OutboundRequestId) {
        self.awaiting.remove(&request);
    }

    /// Whether it's waiting on grants, or on members keeping what's handed
    /// to them.
    pub fn waiting(&self) -> bool {
        !self.awaiting.is_empty() || !self.pushing.is_empty()
    }

    pub const fn decided(&self) -> bool {
        self.decided
    }

    /// Once every member's answered, what's to go: of what's still worth
    /// less than its space here by what members said, first what's worth
    /// its space on another volume of this node's, which is moved there
    /// now; then, handing off, what to hand to whom first, a member it's
    /// worth more to whose copy would make up for those here, about
    /// `HANDING` at most each; and what can go now, with another copy
    /// left.
    pub fn decide(&mut self, catalog: &Catalog) -> Result<(Vec<Multihash>, Handing)> {
        self.decided = true;
        let (mut now, mut hand) = (Vec::new(), Handing::new());
        let mut sent: BTreeMap<PeerId, u64> = BTreeMap::new();
        let (mut handing, mut moving) = (0u64, 0u64);
        // Moving onto a slow volume, a remote's, holds the loop: what's not
        // moved in about a step's time is moved by the next trim
        let began = std::time::Instant::now();
        for (key, candidate) in &mut self.candidates {
            let Ok(multihash) = <Multihash>::decode(key) else {
                continue;
            };
            if candidate.refused || !candidate.goes(candidate.costs(self.public)) {
                continue;
            }
            // A member holding a copy on a volume this node's copy's on
            // mounts it too: letting go here would take theirs. Once that's
            // sighted, the volume's no longer this node's to let go on
            let shared: HashSet<&[u8]> = candidate.granted.values().flatten().map(|replica| replica.label.as_slice()).collect();
            if candidate.mine.iter().any(|replica| shared.contains(replica.label.as_slice())) {
                continue;
            }
            // Moved here, there are as many copies as before, and it's
            // worth its space where it is
            if candidate.worth.is_some() && moving < HANDING {
                let size = catalog.held_size(multihash.as_ref())?.unwrap_or_default();
                if let Some(f) = catalog.cheaper_for(multihash.as_ref(), size, candidate.value())? {
                    // Out of time, it's left as it is, to be moved later,
                    // not let go of or handed off for want of it
                    if began.elapsed() >= crate::net::pace::HELD {
                        continue;
                    }
                    if catalog.move_to(multihash.as_ref(), f)? {
                        moving = moving.saturating_add(size);
                        self.report.moved = self.report.moved.saturating_add(1);
                        continue;
                    }
                }
            }
            // One that holds none makes up for the copy here; what's the
            // public's alone is never pushed
            let (before, without) = (candidate.now(), candidate.without());
            if let Some(worth) = candidate.worth.filter(|_| self.hand_off && handing < HANDING && !without.covers(before)) {
                let size = catalog.held_size(multihash.as_ref())?.unwrap_or_default();
                let offers = self.offers.iter().filter(|(peer, _)| !candidate.granted.contains_key(*peer));
                if let Some(to) = choose(key, without, offers, worth, size, &sent) {
                    let given = sent.entry(to).or_default();
                    *given = given.saturating_add(size);
                    handing = handing.saturating_add(size);
                    candidate.to = Some((to, before));
                    hand.entry(to).or_default().push(multihash);
                    continue;
                }
            }
            if candidate.spare() {
                now.push(multihash);
            }
        }
        Ok((now, hand))
    }

    /// A push of what's handed off, sent.
    pub fn sent_push(&mut self, request: OutboundRequestId) {
        self.pushing.insert(request);
    }

    pub fn pushed(&self, request: OutboundRequestId) -> bool {
        self.pushing.contains(&request)
    }

    /// Take in what a member kept of what was handed to it.
    pub fn kept(&mut self, request: OutboundRequestId, peer: PeerId, kept: &Kept) {
        if !self.pushing.remove(&request) {
            return;
        }
        for (key, replicas) in kept.copies() {
            if let Some(candidate) = self.candidates.get_mut(key) {
                candidate.granted.insert(peer, replicas.to_vec());
            }
        }
    }

    /// A push which failed: what it carried stays.
    pub fn push_failed(&mut self, request: OutboundRequestId) {
        self.pushing.remove(&request);
    }

    /// Of what was handed off, what can go now that members have kept it,
    /// unless it's since given way to a member letting go of it first.
    pub fn handed(&self) -> Vec<Multihash> {
        self.candidates
            .iter()
            .filter(|(_, candidate)| !candidate.refused && candidate.to.is_some_and(|(_, before)| candidate.enough(before)))
            .filter_map(|(key, _)| <Multihash>::decode(key).ok())
            .collect()
    }

    /// Note what was let go of, and how much of it was handed off.
    pub const fn dropped(&mut self, blocks: usize, handed: usize, freed: u64) {
        self.report.dropped = self.report.dropped.saturating_add(blocks);
        self.report.handed = self.report.handed.saturating_add(handed);
        self.report.freed = self.report.freed.saturating_add(freed);
    }

    pub fn report(&self) -> Report {
        self.report.clone()
    }
}

/// Answer an intent: the copies held here of what it names, refusing
/// what a trim here lets go of first, and giving way where the asker
/// does; and where this would keep a block handed to it.
pub fn answer(catalog: &Catalog, me: &PeerId, peer: &PeerId, intent: &Intent, trims: &mut [&mut Trim]) -> Result<Grant> {
    let mut grant = Grant { offer: Some(offered(catalog)?), ..Grant::default() };
    for key in &intent.keys {
        let Ok(multihash) = <Multihash>::decode(key) else {
            continue;
        };
        if !catalog.has(multihash.as_ref())? || !catalog.visible(multihash.as_ref())? {
            continue;
        }
        let mine = trims.iter().any(|trim| trim.means(key));
        if mine && !drops_before(key, peer, me) {
            grant.refused.push(key.clone());
            continue;
        }
        for trim in trims.iter_mut() {
            trim.give_way(key);
        }
        grant.held.push((key.clone(), catalog.replicas(multihash.as_ref())?));
    }
    Ok(grant)
}

/// What was let go of, to tell members.
pub fn dropped(keys: &[Multihash]) -> Dropped {
    Dropped { keys: keys.iter().map(|key| ByteBuf::from(key.to_bytes())).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trim_waits_by_the_share_it_let_go_of() {
        let report = |considered, dropped| Report { considered, dropped, ..Default::default() };
        let took = Duration::from_millis(500);
        assert_eq!(pause(&report(100, 100), took), Duration::ZERO, "everything went: at once");
        assert_eq!(pause(&report(100, 50), took), took, "half went: as long again");
        assert_eq!(pause(&report(100, 3), took), Duration::from_nanos(500_000_000 * 97 / 3), "3 of 100: 32 times as long");
        assert_eq!(pause(&report(100, 3), Duration::from_secs(1)), LONGEST_PAUSE, "but no longer than the longest pause");
        assert_eq!(pause(&report(100, 0), took), LONGEST_PAUSE, "nothing went");
        assert_eq!(pause(&report(0, 0), took), LONGEST_PAUSE, "nothing looked at");
    }

    #[test]
    fn copies_here_are_worth_what_they_add_to_each_count() {
        let worth = Worth::even(2, 0.1);
        let replica = |label: u8| Replica { label: vec![label], risks: Vec::new() };
        let elsewhere = BTreeMap::from([(PeerId::random(), vec![replica(9)])]);
        let candidate = |mine: Vec<Replica>| Candidate { granted: elsewhere.clone(), ..Candidate::new(mine, Vec::new(), Some(worth), 1.0, Values::default()) };
        // One copy here, one elsewhere: the second of each count
        assert!((candidate(vec![replica(1)]).value() - 1.0).abs() < 1e-12);
        // Two disks here: the node's one, and both volumes
        assert!((candidate(vec![replica(1), replica(2)]).value() - 1.05).abs() < 1e-12);
        // The last copy
        let alone = Candidate::new(vec![replica(1)], Vec::new(), Some(worth), 1.0, Values::default());
        assert!((alone.value() - 10.0).abs() < 1e-9);
        assert!(!alone.spare() && candidate(vec![replica(1)]).spare());
    }

    #[test]
    fn what_a_copy_is_used_here_keeps_it_till_space_costs_more() {
        let worth = Some(Worth::even(2, 0.1));
        let replica = |label: u8| Replica { label: vec![label], risks: Vec::new() };
        let at = |own: f64| Costs { own, public: f64::INFINITY };
        let idle = Candidate::new(vec![replica(1)], vec![replica(2), replica(3)], worth, 1.0, Values::default());
        let used = Candidate::new(vec![replica(1)], vec![replica(2), replica(3)], worth, 1.0, Values { here: 1.5, ..Values::default() });
        assert!(idle.goes(at(1.0)), "a third copy, worth 0.1, at half full");
        assert!(!used.goes(at(1.0)), "read about once and a half a ttl");
        assert!(used.goes(at(2.0)), "but not past two thirds full");
    }

    #[test]
    fn the_public_is_held_within_its_share_and_the_nodes_own_copies_take_the_rest() {
        let replica = |label: u8| Replica { label: vec![label], risks: Vec::new() };
        let asked = |served: f64| Values { served, leased: true, ..Values::default() };
        // A copy adding nothing, the volumes staying holding it, that the
        // public asks for daily, of ten strangers
        let third = Candidate::new(vec![replica(1)], vec![replica(2), replica(3)], Some(Worth::even(2, 0.1)), 1.0, asked(7.0));
        assert!(!third.goes(Costs { own: 1.0, public: 0.0 }), "the share empty, it's held");
        assert!(third.public(Costs { own: 1.0, public: 0.0 }));
        assert!(!third.goes(Costs { own: 1.0, public: 7.0 }), "till the share's seven eighths full");
        assert!(third.goes(Costs { own: 1.0, public: 7.5 }));
        assert!(!third.public(Costs { own: 0.0, public: 0.0 }), "worth its space to the node, space costing nothing, it's the node's own");
        // Its lease lapsed, nothing holds it for the public
        let lapsed = Candidate::new(vec![replica(1)], vec![replica(2)], Some(Worth::even(1, 0.1)), 1.0, Values { leased: false, ..asked(7.0) });
        assert!(lapsed.goes(Costs { own: 1.0, public: 0.0 }));
        // The public's alone: worth nothing but what it's asked, and can go
        // with no other copy
        let only = Candidate::new(vec![replica(1)], Vec::new(), None, 0.5, asked(0.1));
        assert!(!only.goes(Costs { own: 0.5, public: 0.1 }) && only.goes(Costs { own: 0.5, public: 0.2 }));
        assert!(only.spare(), "no one's to lose");
    }

    #[test]
    fn only_leaves_in_the_repos_own_stores_can_be_let_go_of() {
        use crate::block::Block;
        use crate::cid::{CidRef, CidVersion, Cidv1Spec, DAG_CBOR_CODEC};
        use crate::multihash::MultihashFunc;
        let scratch = crate::testutil::Scratch::new("trim-drop");
        let catalog = Catalog::open_repo(scratch.path()).expect("open");
        let small = Block::hash(Cidv1Spec::default(), b"small leaf".as_slice().into());
        // Large enough for the shards
        let large = Block::hash(Cidv1Spec::default(), vec![7u8; 128 << 10].into());
        let data = crate::dagcbor::to_vec(&crate::model::Ipld::List(vec![crate::model::Ipld::Link(small.cid().clone().into())])).expect("encode");
        let structure = Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into());
        for block in [&small, &large, &structure] {
            catalog.put_block(block, CidVersion::V1).expect("put");
        }
        assert_eq!(catalog.store_of(large.cid().multihash()).expect("store").as_deref(), Some("flatfs"));
        assert!(!catalog.can_drop(structure.cid().multihash(), &catalog.droppable_volumes().expect("volumes")).expect("can"), "structure stays");
        assert_eq!(catalog.drop_copies(structure.cid().multihash()).expect("drop"), None);
        assert_eq!(catalog.drop_copies(small.cid().multihash()).expect("drop"), Some(10));
        assert_eq!(catalog.drop_copies(large.cid().multihash()).expect("drop"), Some(128 << 10));
        for leaf in [&small, &large] {
            assert!(!catalog.has(leaf.cid().multihash()).expect("has"));
            assert_eq!(catalog.get_block(&leaf.cid().clone().into()).expect("get"), None);
        }
        // And the shards forget it, so a reopened catalog doesn't find it
        drop(catalog);
        let catalog = Catalog::open_repo(scratch.path()).expect("reopen");
        assert!(!catalog.has(large.cid().multihash()).expect("has"));
    }

    #[test]
    fn a_copy_pinned_here_is_never_let_go_of_while_its_pin_is_held() {
        use crate::block::Block;
        use crate::cid::{AnyCid, CidRef as _, CidVersion, Cidv1Spec};
        let scratch = crate::testutil::Scratch::new("trim-pinned");
        let mut catalog = Catalog::open_repo(scratch.path()).expect("open");
        // Large enough for the shards, so it's a copy that can go
        let leaf = Block::hash(Cidv1Spec::default(), vec![7u8; 128 << 10].into());
        catalog.put_block(&leaf, CidVersion::V1).expect("put");
        let cid = AnyCid::V1(leaf.cid().clone());
        catalog.keep(&cid).expect("keep");
        let sightings = Sightings::open(catalog.db().clone()).expect("sightings");
        let considered = |catalog: &Catalog| {
            let scales = Scales { copies: 2, q: 0.1, q_node: 0.1, cost: 1.0 };
            Trim::start(catalog, &sightings, &[], scales, 0.0, true, [Multihash::decode(&leaf.cid().multihash().to_bytes()).expect("key")]).expect("start").0.report().considered
        };
        // Nearly full, space costs more than the copy's worth
        let full = |catalog: &mut Catalog, bytes| catalog.load_volumes(&crate::store::Capacities { own: Some(crate::config::Capacity::Bytes(bytes)), volumes: BTreeMap::new() });
        full(&mut catalog, 135_000);
        assert_eq!(considered(&catalog), 1);
        let me = catalog.signer().map(crate::keys::Key::id).expect("a key");
        catalog.keep_on(&cid, None, &[me]).expect("pin");
        assert_eq!(crate::pin::look(&catalog).expect("look").held, 1);
        assert_eq!(considered(&catalog), 0, "pinned here");
        // A pin refused, for want of room, holds nothing
        full(&mut catalog, 100_000);
        assert_eq!(crate::pin::look(&catalog).expect("look").held, 0);
        assert_eq!(considered(&catalog), 1);
    }

    #[test]
    fn the_lowest_ranked_lets_go_first() {
        let (a, b) = (PeerId::random(), PeerId::random());
        for key in 0..32u8 {
            assert_ne!(drops_before(&[key], &a, &b), drops_before(&[key], &b, &a));
        }
    }
}
