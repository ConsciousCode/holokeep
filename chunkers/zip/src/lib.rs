//! Where to cut a zip: at the start and end of each file's bytes in it,
//! packed or not. Each is packed alone, so two zips holding the same file
//! packed the same way, as two versions of a `.docx`, `.epub` or `.jar`
//! mostly do, share its blocks; and one stored as it is, unpacked, has the
//! same leaves as the file imported alone.
//!
//! Where the files are is read from the zip's directory, at its end, as
//! a file's own header may not say how long it is. Files smaller than
//! `SMALLEST` aren't cut around, as a block of their own would cost more
//! than sharing it saves. `chunkers/hk.rs` has how this and hk call each
//! other.

#[path = "../../hk.rs"]
mod hk;

use hk::{Cuts, bytes, in_order};

const ABOUT: &str = "interface = 1\ngives = \"cuts\"\nresumes = true\nbegins = [{ at = 0, hex = \"504b0304\" }]\n";

/// The least a file's bytes may be to be cut around.
const SMALLEST: u64 = 16 << 10;

/// The end of the directory, and where it says zip64's is.
const END: u32 = 0x0605_4b50;
const END_LEN: u64 = 22;
const LOCATOR: u32 = 0x0706_4b50;
const LOCATOR_LEN: u64 = 20;
const END64: u32 = 0x0606_4b50;
/// An entry of the directory, and a file's own header.
const ENTRY: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;
const LOCAL_LEN: u64 = 30;

/// The furthest from the end the directory's end may be, past its comment.
const COMMENT_MOST: u64 = 0xffff;

/// The most entries read: a directory saying more is no zip cut here.
const ENTRIES_MOST: u64 = 1 << 20;

fn u16_at(bytes: &[u8], at: usize) -> Option<u64> { Some(u64::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))) }
fn u32_at(bytes: &[u8], at: usize) -> Option<u64> { Some(u64::from(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))) }
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> { Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?)) }

/// Where to cut it, if it's a zip whose directory can be read.
fn cuts(size: u64) -> Option<Cuts> {
    let (count, from, long) = directory(size)?;
    if count > ENTRIES_MOST || from.checked_add(long)? > size {
        return None;
    }
    let listed = bytes(from, usize::try_from(long).ok()?)?;
    let mut places = vec![from];
    let mut at = 0;
    for _ in 0..count {
        if u32_at(&listed, at)? != u64::from(ENTRY) {
            return None;
        }
        let (mut packed, mut local) = (u32_at(&listed, at + 20)?, u32_at(&listed, at + 42)?);
        let (name, extra, comment) = (u16_at(&listed, at + 28)?, u16_at(&listed, at + 30)?, u16_at(&listed, at + 32)?);
        let extras = listed.get(at + 46 + name as usize..at + 46 + (name + extra) as usize)?;
        if packed == 0xffff_ffff || local == 0xffff_ffff {
            (packed, local) = wide(&listed, at, extras, packed, local)?;
        }
        if packed >= SMALLEST
            && let Some(start) = start(local, size)
        {
            places.extend([local, start, start.checked_add(packed)?]);
        }
        at += 46 + (name + extra + comment) as usize;
    }
    Some(in_order(places, size))
}

/// How many entries the directory has, where it is and how long.
fn directory(size: u64) -> Option<(u64, u64, u64)> {
    let tail = size.min(COMMENT_MOST + END_LEN);
    let end = bytes(size - tail, usize::try_from(tail).ok()?)?;
    let found = (0..=end.len().checked_sub(END_LEN as usize)?).rev().find(|&at| u32_at(&end, at) == Some(u64::from(END)))?;
    let (count, long, from) = (u16_at(&end, found + 10)?, u32_at(&end, found + 12)?, u32_at(&end, found + 16)?);
    if count != 0xffff && long != 0xffff_ffff && from != 0xffff_ffff {
        return Some((count, from, long));
    }
    // zip64's end, where its locator, just before, says
    let locator = bytes((size - tail + found as u64).checked_sub(LOCATOR_LEN)?, LOCATOR_LEN as usize)?;
    if u32_at(&locator, 0)? != u64::from(LOCATOR) {
        return None;
    }
    let end64 = bytes(u64_at(&locator, 8)?, 56)?;
    (u32_at(&end64, 0)? == u64::from(END64)).then_some(())?;
    // Only what's too big for the end's own fields is taken from zip64's
    let count = if count == 0xffff { u64_at(&end64, 32)? } else { count };
    let long = if long == 0xffff_ffff { u64_at(&end64, 40)? } else { long };
    let from = if from == 0xffff_ffff { u64_at(&end64, 48)? } else { from };
    Some((count, from, long))
}

/// What zip64's extra field says of an entry too big for the directory's
/// own fields: those that are all ones are in it, in this order.
fn wide(listed: &[u8], at: usize, mut extras: &[u8], packed: u64, local: u64) -> Option<(u64, u64)> {
    while extras.len() >= 4 {
        let (id, len) = (u16_at(extras, 0)?, u16_at(extras, 2)? as usize);
        let field = extras.get(4..4 + len)?;
        if id == 1 {
            let mut values = field.chunks_exact(8).filter_map(|value| u64_at(value, 0));
            let unpacked = u32_at(listed, at + 24)?;
            if unpacked == 0xffff_ffff {
                values.next()?;
            }
            let packed = if packed == 0xffff_ffff { values.next()? } else { packed };
            let local = if local == 0xffff_ffff { values.next()? } else { local };
            return Some((packed, local));
        }
        extras = extras.get(4 + len..)?;
    }
    None
}

/// Where a file's bytes begin, after its own header at `local`.
fn start(local: u64, size: u64) -> Option<u64> {
    let header = bytes(local, LOCAL_LEN as usize)?;
    if u32_at(&header, 0)? != u64::from(LOCAL) {
        return None;
    }
    let start = local + LOCAL_LEN + u16_at(&header, 26)? + u16_at(&header, 28)?;
    (start <= size).then_some(start)
}
