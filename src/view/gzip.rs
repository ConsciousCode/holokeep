//! What's in a gzipped file: one file, of no name that counts.
//!
//! Gzip doesn't say how long what's in it is, but for the last 32 bits of
//! it, and that only of its last part if it has several, so its size is
//! known once it's all been inflated.

use std::io;
use std::sync::Arc;

use super::inflate::{Reading, Wrap};
use super::{Bytes, exactly};
use crate::unixfs::Meta;

/// What gzip begins with: its signature, and that it's deflated.
pub const BEGINS: [(usize, &[u8]); 1] = [(0, b"\x1f\x8b\x08")];

/// The longest name or comment read past.
const TEXT_MOST: usize = 64 << 10;

/// What a header says.
pub struct Header {
    /// How long it is.
    pub len: u64,
    mtime: u32,
}

/// The header at a place, if there's one: what's after the last of them is
/// nothing, or is to be ignored, as `gzip` does.
pub fn header(src: &dyn Bytes, at: u64) -> io::Result<Option<Header>> {
    let fixed = src.read_at(at, 10)?;
    let (Some(&flags), Some(Ok(mtime)), true) = (fixed.get(3), fixed.get(4..8).map(<[u8; 4]>::try_from), fixed.len() == 10 && fixed.starts_with(b"\x1f\x8b\x08")) else {
        return Ok(None);
    };
    // Flags of things made up since, which can't be read past
    if flags & 0xe0 != 0 {
        return Ok(None);
    }
    let mut len = 10_u64;
    if flags & 4 != 0 {
        let extra: [u8; 2] = exactly(src, at.saturating_add(len), 2)?.try_into().unwrap_or_default();
        len = len.saturating_add(2).saturating_add(u16::from_le_bytes(extra).into());
    }
    for text in [8, 16] {
        if flags & text != 0 {
            let read = src.read_at(at.saturating_add(len), TEXT_MOST)?;
            let Some(end) = read.iter().position(|&byte| byte == 0) else {
                return Ok(None);
            };
            len = len.saturating_add(u64::try_from(end).unwrap_or(u64::MAX)).saturating_add(1);
        }
    }
    if flags & 2 != 0 {
        len = len.saturating_add(2);
    }
    Ok(Some(Header { len, mtime: u32::from_le_bytes(mtime) }))
}

/// What's said of what's in some bytes, or none if they aren't gzip's.
pub fn open(src: &dyn Bytes) -> io::Result<Option<Meta>> {
    Ok(header(src, 0)?.map(|header| Meta { mode: None, mtime: (header.mtime != 0).then(|| (header.mtime.into(), 0)) }))
}

/// What's in some gzip.
pub struct Contents<'a> {
    pub src: Box<dyn Bytes + 'a>,
    pub reading: Arc<Reading>,
}

impl Bytes for Contents<'_> {
    fn size(&self) -> io::Result<u64> { self.reading.inflated.size(&*self.src, &Wrap::Gzip) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        self.reading.inflated.read_at(&*self.src, &Wrap::Gzip, offset, size)
    }
}

#[cfg(test)]
pub mod tests;
