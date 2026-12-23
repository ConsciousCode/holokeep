//! Pins: keeps that name devices, each of which holds a copy of what they
//! keep, whatever space costs it, as `hk keep add --on <machine>` makes.
//!
//! A machine holds its pins in the order they came to it, as long as they
//! fit within its capacity, all its volumes' together: one that won't fit
//! beside those before it is refused, and said so in its log, so pins it
//! holds already come first. A pin's size is what's here of what it keeps,
//! and what isn't as the directories linking to it say, with what's below
//! it; anything else is guessed by what's here, which grows truer as it's
//! fetched. With no capacity stated, nothing's refused.
//!
//! What a pin it holds keeps that isn't here is fetched, a batch at a
//! time, and nothing pinned on it is trimmed (see `net::trim`). Its copy
//! counts among a block's copies, as any other, so the rest of the mesh
//! keeps as many as it would without it.

use crate::model::Link;
use crate::store::{Catalog, Result};

/// The most of what's pinned and isn't here that one look finds to fetch.
pub const LACKING_MOST: usize = 512;

/// What a block not here, and of no size a link says, is guessed to take,
/// while nothing's here of its pin to guess by.
const GUESS: u64 = 256 << 10;

/// What a look at a machine's pins found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Looked {
    /// How many pins it holds.
    pub held: usize,
    /// The pins it won't hold, by CID, each with its size and how much of
    /// the capacity those before it take.
    pub refused: Vec<(Link, u64, u64)>,
    /// The capacity, if one's stated.
    pub capacity: Option<u64>,
    /// About how much of it the pins it holds take.
    pub taken: u64,
    /// What's pinned and not here, to fetch.
    pub lacking: Vec<Link>,
}

/// This machine's capacity: all its volumes' together, if any is stated.
pub fn capacity(catalog: &Catalog) -> Result<Option<u64>> {
    let filesystems = catalog.filesystems()?;
    Ok((!filesystems.is_empty()).then(|| filesystems.iter().fold(0u64, |all, filesystem| all.saturating_add(filesystem.capacity()))))
}

/// About how much a pin of these takes.
pub fn size(catalog: &Catalog, targets: &[Link]) -> Result<u64> {
    let mut size = 0u64;
    for target in targets {
        let reach = catalog.reach_size(target)?;
        let each = reach.here.checked_div(reach.blocks).unwrap_or(GUESS);
        size = size.saturating_add(reach.here).saturating_add(reach.linked).saturating_add(reach.unknown.saturating_mul(each));
    }
    Ok(size)
}

/// Look at the pins on this machine, by any key of it: hold those that
/// fit, oldest first, refuse the rest, and find what those it holds lack
/// here.
pub fn look(catalog: &Catalog) -> Result<Looked> {
    let Some(claims) = catalog.claims() else {
        return Ok(Looked::default());
    };
    let mut pins = Vec::new();
    for me in catalog.mine() {
        pins.extend(claims.pins_on(&me)?);
    }
    pins.sort_by_key(|(id, _, _)| *id);
    pins.dedup_by_key(|(id, _, _)| *id);
    let mut looked = Looked { capacity: capacity(catalog)?, ..Looked::default() };
    let (mut taken, mut refused, mut held) = (0u64, Vec::new(), Vec::new());
    for (id, cid, targets) in pins {
        let size = size(catalog, &targets)?;
        if looked.capacity.is_some_and(|capacity| taken.saturating_add(size) > capacity) {
            refused.push(id);
            looked.refused.push((cid, size, taken));
            continue;
        }
        taken = taken.saturating_add(size);
        looked.held = looked.held.saturating_add(1);
        held.extend(targets);
    }
    looked.taken = taken;
    claims.refuse_pins(&refused)?;
    looked.lacking = catalog.reach_lacking(&held, LACKING_MOST)?;
    Ok(looked)
}

#[cfg(test)]
mod tests;
