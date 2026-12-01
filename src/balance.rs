//! Replication as a balance: a copy is kept where it's worth more than
//! the space it takes.
//!
//! The copies a block settles at follow from how full the mesh is,
//! rather than being a count set in advance. See the wiki's "Replication
//! as a Balance".
//!
//! Space costs the odds of being full, `p / (1 − p)`: 1 at half full,
//! without bound as a node fills. A copy is worth how much it lowers
//! the chance of losing its block, each copy being lost with the same
//! chance `q`, weighted so that a block's `n`-th copy, `n` its
//! `copies`, is worth 1: the `k`-th is worth `q^(k − n)`.
//!
//! Copies are counted twice (see `Counts`): by volume, against losing the
//! bits, and by node, against losing access. A copy's worth is half what
//! it adds to each count, so one on a new node and a new volume is worth
//! `q^(k − n)` as above, a second copy on another disk of a node already
//! holding the block half that, and with one volume to each node nothing
//! changes. See the wiki's "Bits and access".

use serde::{Deserialize, Serialize};

/// The chance of a copy being lost, as assumed till more's known.
pub const PRIOR: f64 = 0.1;

/// How full a node is: what it stores, and what it would store at most,
/// its capacity or else what it stores and its free space together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fill {
    pub stored: u64,
    pub capacity: u64,
}

impl Fill {
    /// How full a node is that stores this much, under a capacity if it
    /// has one, else with this much free; None if neither's known.
    pub fn of(stored: u64, capacity: Option<u64>, free: Option<u64>) -> Option<Self> {
        let capacity = capacity.or_else(|| free.map(|free| free.saturating_add(stored)))?;
        Some(Self { stored, capacity })
    }

    /// What space costs here: the odds of being full.
    pub fn cost(self) -> f64 {
        self.cost_with(0)
    }

    /// What space would cost here with this much more stored.
    pub fn cost_with(self, more: u64) -> f64 {
        let stored = self.stored.saturating_add(more);
        if stored >= self.capacity {
            return f64::INFINITY;
        }
        // Space short of the capacity, over what's stored, inverted
        let free = self.capacity.saturating_sub(stored);
        lossy(stored) / lossy(free)
    }

    /// The share of the capacity stored.
    pub fn share(self) -> f64 {
        if self.capacity == 0 {
            return 1.0;
        }
        lossy(self.stored) / lossy(self.capacity)
    }
}

/// What space costs a node whose fill isn't known: as at half full.
pub const UNKNOWN: f64 = 1.0;

/// The cost of a fill that may not be known.
pub fn cost(fill: Option<Fill>, more: u64) -> f64 {
    fill.map_or(UNKNOWN, |fill| fill.cost_with(more))
}

/// What a block's `k`-th copy is worth, of `n` wanted, each copy lost
/// with the chance `q`: `q^(k − n)`.
///
/// A copy that adds nothing, the 0th, is worth nothing. The last copy
/// never goes whatever it's worth; what it's worth says whether it's
/// moved.
pub fn value(k: usize, n: usize, q: f64) -> f64 {
    if k == 0 {
        return 0.0;
    }
    let exponent = i32::try_from(k).unwrap_or(i32::MAX).saturating_sub(i32::try_from(n).unwrap_or(i32::MAX));
    q.clamp(f64::MIN_POSITIVE, 1.0).powi(exponent)
}

/// How many copies a block has, counted twice: the volumes holding it,
/// and the nodes that can reach a copy.
///
/// Its bits are lost only if each volume is, and any node can give it. A
/// volume two nodes mount is one volume and two nodes; two disks of one
/// node, two volumes and a node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Counts {
    pub volumes: usize,
    pub nodes: usize,
}

impl Counts {
    /// With a copy more on a new node, on a new volume.
    #[must_use]
    pub const fn and_node(self) -> Self {
        Self { volumes: self.volumes.saturating_add(1), nodes: self.nodes.saturating_add(1) }
    }

    /// With a copy more on another volume of a node already holding it.
    #[must_use]
    pub const fn and_volume(self) -> Self {
        Self { volumes: self.volumes.saturating_add(1), nodes: self.nodes }
    }

    /// Whether there are at least as many of each as `other` has.
    pub const fn covers(self, other: Self) -> bool {
        self.volumes >= other.volumes && self.nodes >= other.nodes
    }
}

/// What a block's copies are worth: `n` wanted, each volume's lost with
/// the chance `q`, and each node out of reach with the chance `q_node`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Worth {
    pub n: usize,
    pub q: f64,
    pub q_node: f64,
}

impl Worth {
    /// What its `k`-th copy is worth, by volume.
    pub fn of(self, k: usize) -> f64 {
        value(k, self.n, self.q)
    }

    /// What its `k`-th copy is worth, by node.
    pub fn of_node(self, k: usize) -> f64 {
        value(k, self.n, self.q_node)
    }

    /// Copies weighed with the same chance of losing either.
    pub const fn even(n: usize, q: f64) -> Self {
        Self { n, q, q_node: q }
    }

    /// What every copy's worth to a block that wants only one where it
    /// counts, such as a client's, whose own copies don't: all there is.
    pub const EVERYTHING: Self = Self::even(usize::MAX, PRIOR);

    /// What copies taking a block from `without` to `with` are worth:
    /// half of what each count gains, each copy more by the copy that
    /// makes it so, by its own chance of loss.
    pub fn adds(self, without: Counts, with: Counts) -> f64 {
        let volumes: f64 = (without.volumes.saturating_add(1)..=with.volumes).map(|k| self.of(k)).sum();
        let nodes: f64 = (without.nodes.saturating_add(1)..=with.nodes).map(|k| self.of_node(k)).sum();
        f64::midpoint(volumes, nodes)
    }

    /// Whether copies taking a block from `without` to `with` are worth
    /// what space costs: a copy's taken where it's worth as much, and goes
    /// only where it's worth less, so a node whose fill isn't known, as at
    /// half full, keeps a block's `n`-th copy and no more.
    pub fn outweighs(self, without: Counts, with: Counts, cost: f64) -> bool {
        self.adds(without, with) >= cost
    }
}

/// What a node weighs copies by.
///
/// The copies a block wants unless a keep says otherwise, the chances of
/// losing a volume's copy and of a node's being out of reach, and what
/// space costs, here or, cheapest, elsewhere, as what's weighing asks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scales {
    pub copies: usize,
    pub q: f64,
    pub q_node: f64,
    pub cost: f64,
}

impl Scales {
    /// What the copies of a block wanting `n` are worth.
    pub const fn worth(self, n: usize) -> Worth {
        Worth { n, q: self.q, q_node: self.q_node }
    }
}

/// The rendezvous weight of a member whose space costs this: emptier
/// members win in proportion.
pub fn weight(cost: f64) -> f64 {
    1.0 / cost.max(1e-12)
}

/// A share of some bytes, rounded down: as seconds, which scale by a
/// float without a cast, exactly to 2^53.
pub fn share_of(bytes: u64, share: f64) -> u64 {
    std::time::Duration::from_secs(bytes).mul_f64(share.clamp(0.0, 1.0)).as_secs()
}

/// A count as a float, for ratios: exact to 2^53, near enough past it.
fn lossy(n: u64) -> f64 {
    // Two halves, each exact
    let (high, low) = (u32::try_from(n >> 32).unwrap_or(u32::MAX), u32::try_from(n & u64::from(u32::MAX)).unwrap_or(u32::MAX));
    f64::from(high).mul_add(4_294_967_296.0, f64::from(low))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_costs_the_odds_of_being_full() {
        let half = Fill { stored: 50, capacity: 100 };
        assert!((half.cost() - 1.0).abs() < 1e-12);
        assert!((Fill { stored: 90, capacity: 100 }.cost() - 9.0).abs() < 1e-9);
        assert!(Fill { stored: 0, capacity: 100 }.cost().abs() < 1e-12);
        assert!(half.cost_with(50).is_infinite(), "full costs without bound");
        assert!(Fill { stored: 0, capacity: 0 }.cost().is_infinite(), "a capacity of nothing has no room");
        assert!((half.cost_with(30) - 4.0).abs() < 1e-9, "with what it would take");
        assert!((cost(None, 7) - UNKNOWN).abs() < f64::EPSILON);
    }

    #[test]
    fn a_fill_is_under_the_capacity_or_else_the_free_space() {
        assert_eq!(Fill::of(10, Some(100), Some(5)), Some(Fill { stored: 10, capacity: 100 }));
        assert_eq!(Fill::of(10, None, Some(30)), Some(Fill { stored: 10, capacity: 40 }));
        assert_eq!(Fill::of(10, None, None), None);
    }

    #[test]
    fn the_nth_copy_is_worth_what_space_costs_at_half_full() {
        let q = 0.1;
        assert!((value(2, 2, q) - 1.0).abs() < 1e-12);
        assert!((value(3, 2, q) - 0.1).abs() < 1e-12);
        assert!((value(2, 3, q) - 10.0).abs() < 1e-9);
        assert!((value(1, 2, q) - 10.0).abs() < 1e-9);
        assert!(Worth::EVERYTHING.of(1).is_infinite() && Worth::EVERYTHING.of(5).is_infinite());
        assert!(value(0, 2, q).abs() < f64::EPSILON, "a copy adding nothing is worth nothing");
        // Kept till: the 3rd of 2 past 9.1%, the 2nd of 3 past 90.9%
        let till = |v: f64| v / (1.0 + v);
        assert!((till(value(3, 2, q)) - 0.0909).abs() < 1e-3);
        assert!((till(value(2, 3, q)) - 0.909).abs() < 1e-3);
    }

    #[test]
    fn a_copy_is_worth_half_what_it_adds_to_each_count() {
        let worth = Worth::even(2, 0.1);
        let one = Counts { volumes: 1, nodes: 1 };
        // A new node on a new volume, as one copy was before
        assert!((worth.adds(one, one.and_node()) - 1.0).abs() < 1e-12);
        // Another disk of a node that holds it: the bits, not access
        assert!((worth.adds(one, one.and_volume()) - 0.5).abs() < 1e-12);
        // A node mounting a volume that holds it: access, not the bits
        assert!((worth.adds(one, Counts { volumes: 1, nodes: 2 }) - 0.5).abs() < 1e-12);
        // Nothing gained is worth nothing, and the first copy everything
        assert!(worth.adds(one, one).abs() < f64::EPSILON);
        assert!((worth.adds(Counts::default(), one) - 10.0).abs() < 1e-9);
        assert!(Counts { volumes: 2, nodes: 1 }.covers(one) && !one.covers(Counts { volumes: 2, nodes: 1 }));
        // Nodes often out of reach: a copy past n is worth more by node
        let flaky = Worth { q_node: 0.5, ..worth };
        let two = Counts { volumes: 2, nodes: 2 };
        assert!((flaky.adds(two, two.and_node()) - f64::midpoint(0.1, 0.5)).abs() < 1e-12);
        assert!((flaky.adds(two, two.and_volume()) - 0.05).abs() < 1e-12);
    }
}
