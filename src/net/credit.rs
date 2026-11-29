//! What a peer on Amino is worth when it asks for something: its credit,
//! by what it's given this node against what it's taken.
//!
//! Credit is what's believed of a peer's giving back, a Beta posterior
//! in bytes: `(given + a) / (given + taken + a + b)`. A peer never seen
//! has the prior, `a / (a + b)`, which is how cooperative the node means
//! to be with strangers; one that only takes sinks towards nothing, and
//! one that gives towards one. What's given is what was wanted of it and
//! came; what's taken, what was sent it. Both fade by `e` over the
//! ttl, as uses do, so a peer's credit drifts back to the prior once it's
//! gone quiet.
//!
//! Peer ids cost nothing to make, so a stranger's prior is low, and what
//! it can do with it is bounded elsewhere. Credit's held in memory, for
//! the swarm, and starts from the prior again on restart.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use libp2p::PeerId;

/// How many bytes the prior weighs as: a peer giving this much is
/// believed about halfway between the prior and what it's shown.
pub const PRIOR_BYTES: f64 = 1_048_576.0;

/// The most peers remembered: past it, the half least heard from are
/// forgotten.
const REMEMBERED: usize = 1 << 16;

#[derive(Debug, Clone, Copy)]
struct Ledger {
    given: f64,
    taken: f64,
    at: Instant,
}

impl Ledger {
    /// As of `now`, each side faded.
    fn at(self, now: Instant, life: Duration) -> Self {
        let gone = now.saturating_duration_since(self.at).as_secs_f64();
        let kept = (-gone / life.as_secs_f64().max(1.0)).exp();
        Self { given: self.given * kept, taken: self.taken * kept, at: now }
    }
}

/// Each peer's giving and taking.
#[derive(Debug)]
pub struct Credit {
    peers: HashMap<PeerId, Ledger>,
    /// What a stranger's credit is: how cooperative the node means to be.
    prior: f64,
    life: Duration,
}

impl Credit {
    pub fn new(prior: f64, life: Duration) -> Self {
        Self { peers: HashMap::new(), prior: prior.clamp(0.0, 1.0), life }
    }

    /// A peer's sent bytes that were wanted of it.
    pub fn gave(&mut self, peer: PeerId, bytes: usize, now: Instant) {
        self.add(peer, bytes, 0, now);
    }

    /// Bytes sent a peer.
    pub fn took(&mut self, peer: PeerId, bytes: usize, now: Instant) {
        self.add(peer, 0, bytes, now);
    }

    /// What a peer's worth when it asks, between 0 and 1.
    pub fn of(&self, peer: &PeerId, now: Instant) -> f64 {
        let (a, b) = (self.prior * PRIOR_BYTES, (1.0 - self.prior) * PRIOR_BYTES);
        let Ledger { given, taken, .. } = self.peers.get(peer).map_or(Ledger { given: 0.0, taken: 0.0, at: now }, |ledger| ledger.at(now, self.life));
        (given + a) / (given + taken + a + b)
    }

    fn add(&mut self, peer: PeerId, given: usize, taken: usize, now: Instant) {
        let life = self.life;
        let ledger = self.peers.get(&peer).map_or(Ledger { given: 0.0, taken: 0.0, at: now }, |ledger| ledger.at(now, life));
        let bytes = |n: usize| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
        self.peers.insert(peer, Ledger { given: ledger.given + bytes(given), taken: ledger.taken + bytes(taken), at: now });
        if self.peers.len() > REMEMBERED {
            let mut heard: Vec<f64> = self.peers.values().map(|ledger| { let ledger = ledger.at(now, life); ledger.given + ledger.taken }).collect();
            heard.sort_by(f64::total_cmp);
            let half = heard.get(heard.len() / 2).copied().unwrap_or_default();
            self.peers.retain(|_, ledger| { let ledger = ledger.at(now, life); ledger.given + ledger.taken >= half });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1 << 20;

    #[test]
    fn a_stranger_has_the_prior_and_giving_or_taking_moves_it() {
        let now = Instant::now();
        let week = Duration::from_hours(24 * 7);
        let mut credit = Credit::new(0.1, week);
        let (stranger, giver, taker) = (PeerId::random(), PeerId::random(), PeerId::random());
        assert!((credit.of(&stranger, now) - 0.1).abs() < 1e-9);
        credit.gave(giver, MIB, now);
        assert!((credit.of(&giver, now) - 0.55).abs() < 1e-9, "a prior's worth of giving, halfway to one");
        credit.took(taker, 9 * MIB, now);
        assert!((credit.of(&taker, now) - 0.01).abs() < 1e-9, "taking nine priors' worth");
        credit.gave(giver, 0, now + week * 20);
        assert!((credit.of(&giver, now + week * 20) - 0.1).abs() < 1e-6, "gone quiet, back to the prior");
    }

    #[test]
    fn a_giver_that_takes_as_much_sits_at_half() {
        let now = Instant::now();
        let mut credit = Credit::new(0.5, Duration::from_hours(24 * 7));
        let peer = PeerId::random();
        credit.gave(peer, 5 * MIB, now);
        credit.took(peer, 5 * MIB, now);
        assert!((credit.of(&peer, now) - 0.5).abs() < 1e-9);
    }
}
