//! What's in a file zstd packed: one file, as `name.zst@zstd`.
//!
//! A zstd file is frames one after another, and most are of one. A frame
//! may say how much is in it, and does if zstd was given a file rather than
//! a pipe: then its size is known by going over its blocks' headers. One in
//! zstd's seekable format ends with a table of its frames, and is read from
//! any of them. `views/hk.rs` has how this and hk call each other.

use std::io::Read;

use structured_zstd::decoding::{ContentChecksum, FrameDecoder, StreamingDecoder};

#[path = "../../hk.rs"]
mod hk;

use hk::{Part, bytes, stretch};

/// The second way to begin is `pzstd`'s.
const ABOUT: &str = "interface = 1\ngives = \"file\"\nresumes = true\nbegins = [{ at = 0, hex = \"28b52ffd\" }, { at = 0, hex = \"502a4d18\" }]\n";

const MAGIC: u32 = 0xfd2f_b528;

/// Frames to be skipped begin with one of sixteen, that of a seek table the
/// one before the last of them.
const SKIPPED: u32 = 0x184d_2a50;
const TABLE: u32 = 0x184d_2a5e;

/// What a seek table ends with.
const SEEKABLE: u32 = 0x8f92_eab1;

/// The longest seek table read here.
const TABLE_MOST: usize = 4 << 20;

/// How many frames to be skipped may come before the first.
const SKIPPED_MOST: usize = 8;

/// The furthest back in what's unpacked one may go: hk gives 128 MiB of
/// memory. `zstd -19` goes 8 MiB back, and `--ultra -22` up to 128.
const WINDOW_MOST: u64 = 64 << 20;

/// Whether it's zstd's, past any frames to be skipped, which others use too.
fn begins(_size: u64) -> bool {
    let mut at = 0;
    for _ in 0..=SKIPPED_MOST {
        match bytes(at, 4).map(|start| le(&start) as u32) {
            Some(MAGIC) => return true,
            Some(magic) if magic & !15 == SKIPPED => match bytes(at + 4, 4) {
                Some(long) => at += 8 + le(&long),
                None => return false,
            },
            _ => return false,
        }
    }
    false
}

/// What the frames come to, if each says, by the headers of their blocks.
fn length(size: u64) -> Option<u64> {
    let (mut at, mut sum) = (0_u64, 0_u64);
    while at < size {
        let start = bytes(at, 4).map(|start| le(&start) as u32)?;
        if start & !15 == SKIPPED {
            at += 8 + le(&bytes(at + 4, 4)?);
            continue;
        }
        let says = bytes(at + 4, 1)?[0];
        let (single, checked) = (says & 0x20 != 0, says & 4 != 0);
        let dictionary = [0, 1, 2, 4][usize::from(says & 3)];
        let long = match says >> 6 {
            0 if !single => return None,
            by => 1 << by,
        };
        if start != MAGIC {
            return None;
        }
        at += 5 + u64::from(!single) + dictionary;
        let makes = le(&bytes(at, long)?) + if long == 2 { 256 } else { 0 };
        sum = sum.checked_add(makes)?;
        at += long as u64;
        loop {
            let block = le(&bytes(at, 3)?);
            // One of a byte over and over has only that
            at += 3 + if block >> 1 & 3 == 1 { 1 } else { block >> 3 };
            if block & 1 == 1 {
                break;
            }
        }
        at += if checked { 4 } else { 0 };
    }
    (at == size).then_some(sum)
}

fn whole(size: u64) -> Box<dyn Read> { unpacks(0, size) }

fn part(part: &Part) -> Box<dyn Read> { unpacks(part.from, part.from + part.long) }

fn unpacks(at: u64, end: u64) -> Box<dyn Read> {
    let mut decoder = FrameDecoder::new();
    // It doesn't compare them unless it's told to
    decoder.set_content_checksum(ContentChecksum::Verify);
    // It's between the least and the most that may be set
    let _ = decoder.set_max_window_size(WINDOW_MOST);
    Box::new(StreamingDecoder::new_with_decoder(stretch(at, end), decoder))
}

/// Its frames, if it ends with a table of them that's as it should be.
fn parts(size: u64) -> Option<Vec<Part>> {
    let footer = bytes(size.checked_sub(9)?, 9)?;
    let (count, says) = (le(&footer[..4]) as usize, footer[4]);
    if le(&footer[5..]) as u32 != SEEKABLE || says & 0x7c != 0 {
        return None;
    }
    let each = if says & 0x80 != 0 { 12 } else { 8 };
    let long = count.checked_mul(each)?.checked_add(17).filter(|&long| long <= TABLE_MOST)?;
    let first = size.checked_sub(long as u64)?;
    let table = bytes(first, long)?;
    if le(&table[..4]) as u32 != TABLE || le(&table[4..8]) != long as u64 - 8 {
        return None;
    }
    let (mut from, mut at) = (0, 0);
    let mut parts = Vec::with_capacity(count);
    for entry in table[8..long - 9].chunks_exact(each) {
        let (long, makes) = (le(&entry[..4]), le(&entry[4..8]));
        // Some may hold nothing
        if makes > 0 {
            parts.push(Part { from, long, at, makes, with: 0 });
        }
        from += long;
        at += makes;
    }
    (from == first).then_some(parts)
}

/// A number of up to eight bytes.
fn le(bytes: &[u8]) -> u64 { bytes.iter().rev().fold(0, |sum, &byte| sum << 8 | u64::from(byte)) }
