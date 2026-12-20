//! Deflated bytes, read from anywhere in them.
//!
//! What's deflated can only be inflated from its start, as each part may
//! repeat what came before, so it's read in order (see `view::pieces`).
//!
//! Its sums are checked where each ends, if it's read to there.

use std::io;

use crc32fast::Hasher;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use super::pieces::{InOrder, PIECE};
use super::{Bytes, exactly, gzip, invalid};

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

/// How far something's been inflated, to go on from.
#[derive(Clone)]
pub struct Point {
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
    fn begin(wrap: &Wrap) -> Self {
        let (taken, within) = match wrap {
            Wrap::Raw { start, .. } => (*start, true),
            Wrap::Gzip => (0, false),
        };
        Self { inflate: InflateState::new_boxed(DataFormat::Raw), taken, made: 0, sum: Hasher::new(), run: 0, within }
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

impl InOrder for Point {
    type Of = Wrap;
    type Kept = Self;

    fn start(_: &dyn Bytes, wrap: &Wrap) -> io::Result<Self> { Ok(Self::begin(wrap)) }

    fn made(&self) -> u64 { self.made }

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
                *self = Self { taken: self.taken.saturating_add(header.len), made: self.made, within: true, ..Self::begin(wrap) };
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

    fn keep(&self) -> Option<Self> { Some(self.clone()) }

    fn go_on(kept: &Self, _: &Wrap) -> io::Result<Self> { Ok(kept.clone()) }

    // Nearly all of it is the last 32 KiB inflated
    fn held(&self) -> usize { 43 << 10 }
}
