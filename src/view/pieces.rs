//! Bytes that are only made in order, read from anywhere in them.
//!
//! What's packed, or made by a WASM view, is had a piece at a time from
//! its start. The last few pieces are kept, and so is how far making them
//! had got at points along the way: a read begins at the last point before
//! it. Points are few however long it is, as when there would be more,
//! every other goes.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use super::{Bytes, inflate, invalid, wasm};
use crate::dag::len64;

/// How much is made at a time.
pub const PIECE: usize = 256 << 10;
const PIECE_64: u64 = 256 << 10;

/// How many of those pieces are kept.
const PIECES: usize = 16;

/// How many pieces are between points, till there are too many.
const EVERY: u64 = 16;

/// The most points kept, and the most memory they take.
const POINTS: usize = 64;
const POINTS_BYTES: usize = 32 << 20;

/// How far making some bytes has got.
pub trait InOrder: Sized {
    /// What says how they're made.
    type Of;
    /// What's kept of it to go on from.
    type Kept;

    fn start(src: &dyn Bytes, of: &Self::Of) -> io::Result<Self>;

    /// How many have been made.
    fn made(&self) -> u64;

    /// The next `PIECE` of them, fewer only at the end, and whether that's
    /// it.
    fn piece(&mut self, src: &dyn Bytes, of: &Self::Of) -> io::Result<(Vec<u8>, bool)>;

    /// What to go on from here with, if it can be.
    fn keep(&self) -> Option<Self::Kept>;

    fn go_on(kept: &Self::Kept, of: &Self::Of) -> io::Result<Self>;

    /// About how much memory it takes, and so does what's kept of it.
    fn held(&self) -> usize;
}

/// What's kept between reads of something, for whoever reads it next.
#[derive(Default)]
pub struct Reading {
    /// Where a zip's member begins, after its own header.
    pub(super) start: OnceLock<u64>,
    pub(super) inflated: Pieces<inflate::Point>,
    pub(super) ran: Pieces<wasm::Running>,
    pub(super) anywhere: wasm::Anywhere,
    /// How long a program says one file it makes in order is, once it's
    /// asked, if it says.
    pub(super) says: OnceLock<Option<u64>>,
}

impl Reading {
    /// About how much memory it takes, if nothing's reading it now.
    pub fn held(&self) -> usize { self.inflated.held().saturating_add(self.ran.held()).saturating_add(self.anywhere.held()) }
}

/// What's been made of something.
pub(super) struct Pieces<M: InOrder>(Mutex<State<M>>);

impl<M: InOrder> Default for Pieces<M> {
    fn default() -> Self {
        Self(Mutex::new(State { now: None, points: BTreeMap::new(), every: EVERY, pieces: VecDeque::new(), size: None }))
    }
}

struct State<M: InOrder> {
    /// Where the last read got to.
    now: Option<M>,
    /// By how many pieces come before each.
    points: BTreeMap<u64, M::Kept>,
    every: u64,
    pieces: VecDeque<(u64, Arc<[u8]>)>,
    /// How long it all is, once its end's been seen.
    size: Option<u64>,
}

impl<M: InOrder> Pieces<M> {
    /// Up to `size` bytes from `offset`; fewer only at the end.
    pub fn read_at(&self, src: &dyn Bytes, of: &M::Of, mut offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < size {
            let Some(piece) = self.piece(src, of, offset.div_euclid(PIECE_64))? else {
                break;
            };
            let from = piece.get(usize::try_from(offset.rem_euclid(PIECE_64)).unwrap_or(usize::MAX)..).unwrap_or_default();
            let part = from.get(..size.saturating_sub(out.len())).unwrap_or(from);
            if part.is_empty() {
                break;
            }
            out.extend_from_slice(part);
            offset = offset.saturating_add(len64(part));
        }
        Ok(out)
    }

    /// As `read_at`, of what's said to be `long`. At its end it's made to
    /// one further, as it's only there that what it came to is checked.
    pub fn read_of(&self, src: &dyn Bytes, of: &M::Of, (offset, size): (u64, usize), long: u64) -> io::Result<Vec<u8>> {
        let left = usize::try_from(long.saturating_sub(offset)).unwrap_or(usize::MAX);
        if left == 0 {
            return Ok(Vec::new());
        }
        let read = self.read_at(src, of, offset, if left <= size { left.saturating_add(1) } else { size })?;
        if read.len() == left.min(size) { Ok(read) } else { Err(invalid("a file in a view of another size than it says".to_owned())) }
    }

    /// How long it all is, which only making it says.
    pub fn size(&self, src: &dyn Bytes, of: &M::Of) -> io::Result<u64> {
        let known = || self.0.lock().unwrap_or_else(PoisonError::into_inner).size;
        if let Some(size) = known() {
            return Ok(size);
        }
        self.piece(src, of, u64::MAX)?;
        known().ok_or_else(|| invalid("bytes with no end".to_owned()))
    }

    pub fn held(&self) -> usize {
        self.0.try_lock().map_or(0, |state| {
            let each = state.now.as_ref().map_or(0, M::held);
            let pieces: usize = state.pieces.iter().map(|(_, piece)| piece.len()).sum();
            each.saturating_mul(state.points.len().saturating_add(1)).saturating_add(pieces)
        })
    }

    /// How many points are kept.
    #[cfg(test)]
    pub fn points(&self) -> usize {
        self.0.lock().expect("state").points.len()
    }

    /// A piece of it, or none if it ends before that.
    fn piece(&self, src: &dyn Bytes, of: &M::Of, number: u64) -> io::Result<Option<Arc<[u8]>>> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some((_, piece)) = state.pieces.iter().find(|(had, _)| *had == number) {
                return Ok(Some(Arc::clone(piece)));
            }
            if state.size.is_some_and(|size| number.saturating_mul(PIECE_64) >= size) {
                return Ok(None);
            }
            // On from the last read, or a point, whichever's nearer. One
            // that stops part way, as at a block that isn't here, isn't
            // gone on from
            let point = state.points.range(..=number).next_back().map(|(&at, _)| at);
            let now = state.now.take().filter(|now| {
                let at = now.made().div_euclid(PIECE_64);
                at <= number && point.is_none_or(|point| point <= at)
            });
            let mut now = match (now, point.and_then(|point| state.points.get(&point))) {
                (Some(now), _) => now,
                (None, Some(kept)) => M::go_on(kept, of)?,
                (None, None) => M::start(src, of)?,
            };
            let this = now.made().div_euclid(PIECE_64);
            let (piece, ended) = now.piece(src, of)?;
            if ended {
                state.size = Some(now.made());
            } else {
                state.passed(&now);
                state.now = Some(now);
            }
            if state.pieces.len() >= PIECES {
                state.pieces.pop_front();
            }
            state.pieces.push_back((this, piece.into()));
        }
    }
}

impl<M: InOrder> State<M> {
    /// Keep where it's got to, if that's where a point is to be.
    fn passed(&mut self, now: &M) {
        let at = now.made().div_euclid(PIECE_64);
        if at.checked_rem(self.every) != Some(0) || self.points.contains_key(&at) {
            return;
        }
        let most = POINTS.min(POINTS_BYTES.checked_div(now.held()).unwrap_or(POINTS));
        if self.points.len() >= most {
            let every = self.every.saturating_mul(2);
            self.every = every;
            self.points.retain(|at, _| at.checked_rem(every) == Some(0));
            if at.checked_rem(every) != Some(0) {
                return;
            }
        }
        if most > 0 && let Some(kept) = now.keep() {
            self.points.insert(at, kept);
        }
    }
}
