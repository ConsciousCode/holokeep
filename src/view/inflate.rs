//! Deflated bytes, read from anywhere in them.
//!
//! What's deflated can only be inflated from its start, as each part may
//! repeat what came before. So it's inflated a piece at a time, the last
//! few pieces are kept, and so is the state of inflating it at points along
//! the way: a read begins at the last point before it. Points are few
//! however long it is, as when there would be more, every other goes.
//!
//! Its sums are checked where each ends, if it's read to there.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crc32fast::Hasher;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use super::{Bytes, exactly, gzip, invalid};
use crate::dag::len64;

/// How much is inflated at a time.
const PIECE: usize = 256 << 10;
const PIECE_64: u64 = 256 << 10;

/// How many of those pieces are kept.
const PIECES: usize = 16;

/// How many pieces are between points, till there are too many.
const EVERY: u64 = 16;

/// The most points kept, of about 43 KiB each.
const POINTS: usize = 64;

/// How much of what's deflated is had at a time.
const TAKE: usize = 64 << 10;

/// What deflated bytes are in.
pub enum Wrap {
    /// Nothing, as a zip has a member: where they begin and how many they
    /// are, and the size and sum of what they're of.
    Raw { start: u64, packed: u64, size: u64, crc: u32 },
    /// Gzip's headers and sums, one after another if there are several.
    Gzip,
}

/// What's kept between reads of something, for whoever reads it next.
#[derive(Default)]
pub struct Reading {
    /// Where a zip's member begins, after its own header.
    pub(super) start: OnceLock<u64>,
    pub(super) inflated: Inflated,
}

/// What's been inflated of something.
#[derive(Default)]
pub(super) struct Inflated(Mutex<State>);

struct State {
    /// Where the last read got to.
    now: Option<Point>,
    /// By how many pieces come before each.
    points: BTreeMap<u64, Point>,
    every: u64,
    pieces: VecDeque<(u64, Arc<[u8]>)>,
    /// How long it all is, once its end's been seen.
    size: Option<u64>,
}

impl Default for State {
    fn default() -> Self {
        Self { now: None, points: BTreeMap::new(), every: EVERY, pieces: VecDeque::new(), size: None }
    }
}

/// How far something's been inflated, to go on from.
#[derive(Clone)]
struct Point {
    inflate: Box<InflateState>,
    /// Where what's next to inflate is.
    taken: u64,
    made: u64,
    /// Of this run of deflated bytes, which is all there is but in gzip.
    sum: Hasher,
    run: u64,
    /// Whether it's in one, rather than where gzip may have another.
    within: bool,
}

impl Point {
    fn start(wrap: &Wrap) -> Self {
        let (taken, within) = match wrap {
            Wrap::Raw { start, .. } => (*start, true),
            Wrap::Gzip => (0, false),
        };
        Self { inflate: InflateState::new_boxed(DataFormat::Raw), taken, made: 0, sum: Hasher::new(), run: 0, within }
    }

    /// The next piece, shorter only at the end, and whether that's it.
    fn piece(&mut self, src: &dyn Bytes, wrap: &Wrap) -> io::Result<(Vec<u8>, bool)> {
        let mut piece = vec![0; PIECE];
        let mut had = 0_usize;
        let mut ended = false;
        while had < PIECE {
            if !self.within {
                let Some(header) = gzip::header(src, self.taken)? else {
                    ended = true;
                    break;
                };
                *self = Self { taken: self.taken.saturating_add(header.len), made: self.made, within: true, ..Self::start(wrap) };
            }
            let most = match wrap {
                Wrap::Raw { start, packed, .. } => usize::try_from(start.saturating_add(*packed).saturating_sub(self.taken)).unwrap_or(usize::MAX).min(TAKE),
                Wrap::Gzip => TAKE,
            };
            let packed = src.read_at(self.taken, most)?;
            let room = piece.get_mut(had..).unwrap_or_default();
            let did = inflate(&mut self.inflate, &packed, room, MZFlush::None);
            self.sum.update(room.get(..did.bytes_written).unwrap_or_default());
            had = had.saturating_add(did.bytes_written);
            self.taken = self.taken.saturating_add(u64::try_from(did.bytes_consumed).unwrap_or(u64::MAX));
            let wrote = u64::try_from(did.bytes_written).unwrap_or(u64::MAX);
            self.run = self.run.saturating_add(wrote);
            self.made = self.made.saturating_add(wrote);
            match did.status {
                Ok(MZStatus::StreamEnd) => {
                    ended = self.finish(src, wrap)?;
                    if ended {
                        break;
                    }
                },
                Ok(_) | Err(MZError::Buf) if did.bytes_written > 0 || did.bytes_consumed > 0 => {},
                Ok(_) | Err(MZError::Buf) => return Err(invalid("deflated bytes cut short".to_owned())),
                Err(e) => return Err(invalid(format!("bytes that won't inflate: {e:?}"))),
            }
            if matches!(wrap, Wrap::Raw { size, .. } if self.run > *size) {
                return Err(invalid("a zip's member longer than it says".to_owned()));
            }
        }
        piece.truncate(had);
        Ok((piece, ended))
    }

    /// Check a run that's ended, and whether that's the end of it all.
    fn finish(&mut self, src: &dyn Bytes, wrap: &Wrap) -> io::Result<bool> {
        let sum = self.sum.clone().finalize();
        match wrap {
            Wrap::Raw { size, crc, .. } => {
                if self.run != *size {
                    return Err(invalid("a zip's member of another size than it says".to_owned()));
                }
                if sum != *crc {
                    return Err(invalid("a zip's member that isn't what its sum says".to_owned()));
                }
                Ok(true)
            },
            Wrap::Gzip => {
                let ends = exactly(src, self.taken, 8)?;
                // Its size is said only as far as 32 bits go
                let run = self.run.to_le_bytes();
                if ends.get(..4) != Some(sum.to_le_bytes().as_slice()) || ends.get(4..) != run.get(..4) {
                    return Err(invalid("gzip that isn't what its sum says".to_owned()));
                }
                self.taken = self.taken.saturating_add(8);
                self.within = false;
                Ok(false)
            },
        }
    }
}

impl Inflated {
    /// Up to `size` bytes from `offset`; fewer only at the end.
    pub fn read_at(&self, src: &dyn Bytes, wrap: &Wrap, mut offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < size {
            let Some(piece) = self.piece(src, wrap, offset.div_euclid(PIECE_64))? else {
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

    /// How long it all is, which only inflating it says.
    pub fn size(&self, src: &dyn Bytes, wrap: &Wrap) -> io::Result<u64> {
        let known = || self.0.lock().unwrap_or_else(PoisonError::into_inner).size;
        if let Some(size) = known() {
            return Ok(size);
        }
        self.piece(src, wrap, u64::MAX)?;
        known().ok_or_else(|| invalid("deflated bytes with no end".to_owned()))
    }

    /// How many points are kept.
    #[cfg(test)]
    pub fn points(&self) -> usize {
        self.0.lock().expect("state").points.len()
    }

    /// A piece of it, or none if it ends before that.
    fn piece(&self, src: &dyn Bytes, wrap: &Wrap, number: u64) -> io::Result<Option<Arc<[u8]>>> {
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
                let at = now.made.div_euclid(PIECE_64);
                at <= number && point.is_none_or(|point| point <= at)
            });
            let mut now = now.or_else(|| state.points.get(&point?).cloned()).unwrap_or_else(|| Point::start(wrap));
            let this = now.made.div_euclid(PIECE_64);
            let (piece, ended) = now.piece(src, wrap)?;
            if ended {
                state.size = Some(now.made);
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

impl State {
    /// Keep where it's got to, if that's where a point is to be.
    fn passed(&mut self, now: &Point) {
        let at = now.made.div_euclid(PIECE_64);
        if at.checked_rem(self.every) != Some(0) || self.points.contains_key(&at) {
            return;
        }
        if self.points.len() >= POINTS {
            let every = self.every.saturating_mul(2);
            self.every = every;
            self.points.retain(|at, _| at.checked_rem(every) == Some(0));
            if at.checked_rem(every) != Some(0) {
                return;
            }
        }
        self.points.insert(at, now.clone());
    }
}
