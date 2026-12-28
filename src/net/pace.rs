//! How many blocks a step of upkeep takes at once: as many as the node's
//! loop can spare the time for.
//!
//! Upkeep (auditing and trimming) runs on the loop that answers members, so
//! while a step runs, what they ask waits. A step's batch is sized by how
//! long a block took in the steps before it, to hold the loop about
//! [`HELD`]: smaller on a slow disk or a big database, bigger as machines
//! get faster, and nothing to tune for either. What's not taken in one
//! step is taken in the next, which comes sooner for it.

use std::time::Duration;

/// About how long one step may hold the loop: short enough that a member's
/// want waits no longer than a round trip to a far one.
pub const HELD: Duration = Duration::from_millis(100);

/// The fewest blocks a step takes, however slow they've been: below this,
/// what every step costs whatever its size would be most of it.
const LEAST: usize = 16;

/// How many blocks the next step of one kind takes.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// The most a step takes, as it did before any was timed.
    most: usize,
    /// How long a block has taken, as steps have gone, if any has been
    /// timed.
    per_block: Option<Duration>,
}

impl Pace {
    pub const fn new(most: usize) -> Self {
        Self { most, per_block: None }
    }

    /// How many blocks the next step takes: as many as fit in `HELD`, at
    /// least `LEAST` and at most `most`.
    pub fn size(&self) -> usize {
        let Some(per_block) = self.per_block else {
            return self.most;
        };
        let fit = HELD.as_nanos().checked_div(per_block.as_nanos()).unwrap_or(u128::MAX);
        usize::try_from(fit).unwrap_or(usize::MAX).clamp(LEAST.min(self.most), self.most)
    }

    /// A step took `took` over `blocks`: what a block takes is had half
    /// from it and half from those before, so one odd step doesn't swing
    /// the next far.
    pub fn took(&mut self, blocks: usize, took: Duration) {
        let Some(per_block) = u32::try_from(blocks).ok().and_then(|blocks| took.checked_div(blocks)) else {
            return;
        };
        self.per_block = Some(self.per_block.map_or(per_block, |was| was.saturating_add(per_block).checked_div(2).unwrap_or(per_block)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_takes_as_many_as_fit_in_the_time_it_may_hold_the_loop() {
        let mut pace = Pace::new(512);
        assert_eq!(pace.size(), 512, "untimed, as many as ever");
        // 500 in a second: 2 ms each, so 50 fit
        pace.took(500, Duration::from_secs(1));
        assert_eq!(pace.size(), 50);
        // Faster now: what a block takes comes halfway to it
        pace.took(50, Duration::from_millis(50));
        assert_eq!(pace.size(), 66, "1.5 ms each");
        for _ in 0..20 {
            pace.took(pace.size(), Duration::from_micros(10).saturating_mul(u32::try_from(pace.size()).unwrap_or(u32::MAX)));
        }
        assert_eq!(pace.size(), 512, "never more than the most");
        for _ in 0..20 {
            pace.took(pace.size(), Duration::from_secs(1));
        }
        assert_eq!(pace.size(), LEAST, "never fewer than the least");
        pace.took(0, Duration::from_secs(5));
        assert_eq!(pace.size(), LEAST, "a step of nothing says nothing");
        assert_eq!(Pace::new(4).size(), 4);
        let mut small = Pace::new(4);
        small.took(4, Duration::from_secs(4));
        assert_eq!(small.size(), 4, "the least is no more than the most");
    }
}
