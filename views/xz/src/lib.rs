//! What's in a file xz packed: one file, as `name.xz@xz`.
//!
//! An xz file is streams one after another, each blocks and then an index
//! of how long each is. So its size is known without unpacking it, and one
//! of several blocks, as `xz -T0` makes of a long file, is read from any of
//! them. `views/hk.rs` has how this and hk call each other.

use std::io::Read;

use lzma_rust2::XzReader;

#[path = "../../hk.rs"]
mod hk;

use hk::{Part, bytes, stretch};

const ABOUT: &str = "interface = 1\ngives = \"file\"\nresumes = true\nbegins = [{ at = 0, hex = \"fd377a585a00\" }]\n";

const MAGIC: &[u8] = b"\xfd7zXZ\0";

/// A stream's header, and its footer.
const ENDS: u64 = 12;

/// The longest index read here, and the most zeros between streams. A file
/// with more is unpacked in order.
const INDEX_MOST: u64 = 4 << 20;
const PADDING_MOST: u64 = 64 << 10;

/// The most memory unpacking may take, in KiB: hk gives 128 MiB, and some
/// is kept of what's unpacked. `xz -9` takes 65 MiB.
const MEMORY_MOST: u32 = 88 << 10;

fn begins(_size: u64) -> bool { bytes(0, MAGIC.len()).is_some_and(|start| start == MAGIC) }

/// The index says it all.
fn length(size: u64) -> Option<u64> { parts(size).map(|parts| parts.last().map_or(0, |last| last.at + last.makes)) }

fn whole(size: u64) -> Box<dyn Read> { Box::new(XzReader::new_mem_limit(stretch(0, size), true, MEMORY_MOST)) }

/// One block, as a file of its own: what unpacks xz is given a stream's
/// header, the block, and the index and footer of a stream with no other.
fn part(part: &Part) -> Box<dyn Read> {
    let flags = [0, part.with as u8];
    let header = [MAGIC, &flags, &crc32(&flags).to_le_bytes()].concat();
    let mut index = vec![0, 1];
    for mut number in [part.long, part.makes] {
        while number >= 0x80 {
            index.push(number as u8 | 0x80);
            number >>= 7;
        }
        index.push(number as u8);
    }
    index.resize(index.len().next_multiple_of(4), 0);
    index.extend(crc32(&index).to_le_bytes());
    let told = [&(index.len() as u32 / 4 - 1).to_le_bytes()[..], &flags].concat();
    let after = [&index, &crc32(&told).to_le_bytes()[..], &told, b"YZ"].concat();
    let file = std::io::Cursor::new(header).chain(stretch(part.from, part.from + padded(part.long))).chain(std::io::Cursor::new(after));
    Box::new(XzReader::new_mem_limit(file, false, MEMORY_MOST))
}

/// Its blocks, from the index at the end of each stream, last stream first.
/// None if any of it isn't as it should be: unpacking it in order says how.
fn parts(size: u64) -> Option<Vec<Part>> {
    let mut streams = Vec::new();
    let mut end = size;
    while end > 0 {
        let last = end;
        while bytes(end.checked_sub(4)?, 4)? == [0; 4] {
            end -= 4;
            if last - end > PADDING_MOST {
                return None;
            }
        }
        let footer = bytes(end.checked_sub(ENDS)?, 12)?;
        let (sum, told) = (le32(&footer), &footer[4..10]);
        let flags = [footer[8], footer[9]];
        let long = (u64::from(le32(told)) + 1) * 4;
        if footer[10..] != *b"YZ" || sum != crc32(told) || flags[0] != 0 || long > INDEX_MOST {
            return None;
        }
        let at = (end - ENDS).checked_sub(long)?;
        let index = bytes(at, long as usize)?;
        let (index, sum) = index.split_at(index.len() - 4);
        if le32(sum) != crc32(index) {
            return None;
        }
        let blocks = blocks(index)?;
        let packed = blocks.iter().try_fold(0_u64, |sum, (long, _)| sum.checked_add(padded(*long)))?;
        let first = at.checked_sub(packed)?;
        end = first.checked_sub(ENDS)?;
        let header = bytes(end, 8)?;
        if header[..6] != *MAGIC || header[6..] != flags {
            return None;
        }
        streams.push((first, flags[1], blocks));
    }
    let mut parts = Vec::new();
    let mut at = 0_u64;
    for (mut from, check, blocks) in streams.into_iter().rev() {
        for (long, makes) in blocks {
            parts.push(Part { from, long, at, makes, with: check.into() });
            from += padded(long);
            at = at.checked_add(makes)?;
        }
    }
    Some(parts)
}

/// How long each block an index lists is, and what's in it.
fn blocks(index: &[u8]) -> Option<Vec<(u64, u64)>> {
    let mut rest = index.strip_prefix(&[0])?;
    let mut number = || {
        let mut out = 0;
        for shift in (0..63).step_by(7) {
            let (&byte, after) = rest.split_first()?;
            rest = after;
            out |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(out);
            }
        }
        None
    };
    let count = number()?;
    // Each takes two bytes at the least
    if count > index.len() as u64 / 2 {
        return None;
    }
    let blocks = (0..count).map(|_| Some((number()?, number()?))).collect::<Option<Vec<_>>>()?;
    (rest.len() < 4 && rest.iter().all(|&byte| byte == 0)).then_some(blocks)
}

/// Blocks begin at each multiple of four.
fn padded(long: u64) -> u64 { long.next_multiple_of(4) }

fn le32(bytes: &[u8]) -> u32 { u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) }

/// The sum its headers and indexes have. They're short, so it's the plain
/// way to make it.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |sum, &byte| (0..8).fold(sum ^ u32::from(byte), |sum, _| sum >> 1 ^ if sum & 1 == 1 { 0xedb8_8320 } else { 0 }))
}
