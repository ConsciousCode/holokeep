//! What's in a zip, as a view that gives a tree: hk's own is built in, and
//! this is what tests compare with it, to try the interface by.
//!
//! A member's number is where its entry in the zip's list is, so one's read
//! without listing the rest. One that's stored is read from anywhere, and
//! one that's deflated in order.

use std::cell::RefCell;

use crc32fast::Hasher;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

#[link(wasm_import_module = "hk")]
unsafe extern "C" {
    fn size() -> u64;
    fn read(at: u64, into: *mut u8, len: usize) -> usize;
    fn fail(text: *const u8, len: usize) -> !;
}

const ABOUT: &str = "interface = 1\ngives = \"tree\"\nresumes = true\nbegins = [{ at = 0, hex = \"504b0304\" }, { at = 0, hex = \"504b0506\" }]\n";

#[used]
#[unsafe(link_section = "hk-view")]
static SECTION: [u8; ABOUT.len()] = {
    let mut out = [0; ABOUT.len()];
    let mut at = 0;
    while at < out.len() {
        out[at] = ABOUT.as_bytes()[at];
        at += 1;
    }
    out
};

const IN_ORDER: u8 = 1;
const ANYWHERE: u8 = 2;
/// How much is read at once, and given at once of what's deflated.
const PIECE: usize = 64 << 10;
/// The longest an entry of the list can be: its fields, name, what's extra
/// and its comment.
const ENTRY_MOST: usize = 46 + 3 * 65535;

struct State {
    /// Where the list goes on, and where it ends.
    list: u64,
    ends: u64,
    /// What's before the zip, as a program to unpack it.
    before: u64,
    /// The file that's been picked.
    start: u64,
    packed: u64,
    size: u64,
    crc: u32,
    taken: u64,
    made: u64,
    inflate: Option<Box<InflateState>>,
    sum: Option<Hasher>,
    /// What's been given last.
    out: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State { list: 0, ends: 0, before: 0, start: 0, packed: 0, size: 0, crc: 0, taken: 0, made: 0, inflate: None, sum: None, out: Vec::new() })
    };
}

fn had(at: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0; len];
    // SAFETY: hk writes no more than `len` there
    let read = unsafe { read(at, out.as_mut_ptr(), len) };
    out.truncate(read);
    out
}

fn failed(why: &str) -> ! {
    // SAFETY: hk only reads it
    unsafe { fail(why.as_ptr(), why.len()) }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    bytes.get(at..at + 2).map_or_else(|| failed("a zip cut short"), |field| u16::from_le_bytes(field.try_into().unwrap()))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).map_or_else(|| failed("a zip cut short"), |field| u32::from_le_bytes(field.try_into().unwrap()))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    bytes.get(at..at + 8).map_or_else(|| failed("a zip cut short"), |field| u64::from_le_bytes(field.try_into().unwrap()))
}

/// Where this is, to hk.
fn given(bytes: &[u8]) -> u64 {
    (bytes.as_ptr() as u64) << 32 | bytes.len() as u64
}

/// One entry of the list.
struct Entry {
    /// How long it is there.
    len: usize,
    name: Vec<u8>,
    method: u16,
    encrypted: bool,
    crc: u32,
    packed: u64,
    size: u64,
    header: u64,
    mtime: Option<i64>,
    mode: Option<u16>,
    symlink: bool,
}

/// The entry these begin with.
fn entry(bytes: &[u8], before: u64) -> Entry {
    if !bytes.starts_with(b"PK\x01\x02") {
        failed("a zip whose list of members can't be read");
    }
    let (names, extras, comment) = (usize::from(u16_at(bytes, 28)), usize::from(u16_at(bytes, 30)), usize::from(u16_at(bytes, 32)));
    let len = 46 + names + extras + comment;
    if bytes.len() < len {
        failed("a zip whose list of members can't be read");
    }
    let host = bytes[5];
    let (mut packed, mut size, mut header) = (u64::from(u32_at(bytes, 20)), u64::from(u32_at(bytes, 24)), u64::from(u32_at(bytes, 42)));
    let mut mtime = dos(u16_at(bytes, 14), u16_at(bytes, 12));
    let mut extra = &bytes[46 + names..46 + names + extras];
    while extra.len() >= 4 {
        let (id, len) = (u16_at(extra, 0), usize::from(u16_at(extra, 2)));
        let Some(field) = extra.get(4..4 + len) else { break };
        if id == 1 {
            let mut longs = field.chunks_exact(8);
            for short in [&mut size, &mut packed, &mut header] {
                if *short == u64::from(u32::MAX)
                    && let Some(long) = longs.next()
                {
                    *short = u64_at(long, 0);
                }
            }
        } else if id == 0x5455 && len >= 5 && field[0] & 1 != 0 {
            mtime = Some(i64::from(u32_at(field, 1) as i32));
        }
        extra = &extra[4 + len..];
    }
    let mut name = bytes[46..46 + names].to_vec();
    if host == 0 && !name.contains(&b'/') {
        name.iter_mut().filter(|byte| **byte == b'\\').for_each(|byte| *byte = b'/');
    }
    let mode = Some(u16_at(bytes, 40)).filter(|&mode| matches!(host, 3 | 19) && mode != 0);
    let Some(header) = header.checked_add(before) else { failed("a zip whose list of members can't be read") };
    Entry {
        len, name, method: u16_at(bytes, 10), encrypted: bytes[8] & 1 != 0, crc: u32_at(bytes, 16), packed, size, header, mtime,
        mode: mode.map(|mode| mode & 0o777),
        symlink: mode.is_some_and(|mode| mode & 0o170_000 == 0o120_000),
    }
}

/// A DOS date and time, as seconds since 1970, taken as UTC.
fn dos(date: u16, time: u16) -> Option<i64> {
    let (year, month, day) = (1980 + i64::from(date >> 9), usize::from(date >> 5 & 15), i64::from(date & 31));
    if !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let leap = |year: i64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let years: i64 = (1970..year).map(|year| if leap(year) { 366 } else { 365 }).sum();
    let months: i64 = [31, if leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][..month - 1].iter().sum();
    let time = i64::from(time);
    Some((years + months + day - 1) * 86400 + (time >> 11) * 3600 + (time >> 5 & 63) * 60 + (time & 31) * 2)
}

/// Whether it ends as a zip does, and so where its list is.
#[unsafe(no_mangle)]
pub extern "C" fn open() -> u32 {
    // SAFETY: it only says a number
    let whole = unsafe { size() };
    let tail_at = whole.saturating_sub(22 + 65535);
    let tail = had(tail_at, 22 + 65535);
    let Some(end) = (0..(tail.len() + 1).saturating_sub(22)).rev().find(|&at| tail[at..].starts_with(b"PK\x05\x06") && at + 22 + usize::from(u16_at(&tail, at + 20)) <= tail.len()) else {
        return 0;
    };
    let mut ends = tail_at + end as u64;
    let (mut len, mut said) = (u64::from(u32_at(&tail, end + 12)), u64::from(u32_at(&tail, end + 16)));
    if (len == u64::from(u32::MAX) || said == u64::from(u32::MAX)) && ends >= 20 {
        let locator = had(ends - 20, 20);
        if locator.starts_with(b"PK\x06\x07") {
            let record = [(ends - 20).checked_sub(56), Some(u64_at(&locator, 8))].into_iter().flatten()
                .map(|at| (at, had(at, 56))).find(|(_, record)| record.len() == 56 && record.starts_with(b"PK\x06\x06"));
            let Some((at, record)) = record else { failed("a zip over 4 GiB whose end can't be read") };
            (len, said, ends) = (u64_at(&record, 40), u64_at(&record, 48), at);
        }
    }
    let Some(list) = ends.checked_sub(len) else { failed("a zip cut short") };
    let Some(before) = list.checked_sub(said) else { failed("a zip cut short") };
    STATE.with_borrow_mut(|state| (state.list, state.ends, state.before) = (list, ends, before));
    ANYWHERE.into()
}

/// The next entries of the list, as hk reads them.
#[unsafe(no_mangle)]
pub extern "C" fn list() -> u64 {
    STATE.with_borrow_mut(|state| {
        state.out.clear();
        let left = usize::try_from(state.ends - state.list).unwrap_or(usize::MAX);
        let bytes = had(state.list, left.min(PIECE + ENTRY_MOST));
        let mut at = 0;
        while at < bytes.len().min(PIECE) {
            let entry = entry(&bytes[at..], state.before);
            let what = if entry.name.ends_with(b"/") { b'd' } else if entry.symlink { b'l' } else { b'f' };
            state.out.extend([what, if entry.method == 0 { ANYWHERE } else { IN_ORDER }]);
            state.out.extend(entry.mode.unwrap_or(u16::MAX).to_le_bytes());
            state.out.extend(entry.mtime.map_or(u32::MAX, |_| 0).to_le_bytes());
            state.out.extend(entry.mtime.unwrap_or_default().to_le_bytes());
            state.out.extend(entry.size.to_le_bytes());
            state.out.extend((state.list + at as u64).to_le_bytes());
            state.out.extend((entry.name.len() as u32).to_le_bytes());
            state.out.extend(&entry.name);
            at += entry.len;
        }
        state.list += at as u64;
        given(&state.out)
    })
}

/// Make ready to give the member whose entry's here.
#[unsafe(no_mangle)]
pub extern "C" fn pick(id: u64) {
    STATE.with_borrow_mut(|state| {
        let left = usize::try_from(state.ends.saturating_sub(id)).unwrap_or(usize::MAX);
        let entry = entry(&had(id, left.min(ENTRY_MOST)), state.before);
        if entry.encrypted {
            failed("a zip's member that's encrypted");
        }
        match entry.method {
            0 if entry.packed != entry.size => failed("a zip's member of two sizes"),
            0 => {},
            8 => state.inflate = Some(InflateState::new_boxed(DataFormat::Raw)),
            _ => failed("a zip's member packed in a way that can't be read yet"),
        }
        let header = had(entry.header, 30);
        if !header.starts_with(b"PK\x03\x04") {
            failed("a zip whose member isn't where it says");
        }
        state.start = entry.header + 30 + u64::from(u16_at(&header, 26)) + u64::from(u16_at(&header, 28));
        (state.packed, state.size, state.crc) = (entry.packed, entry.size, entry.crc);
        state.sum = Some(Hasher::new());
    });
}

/// Some of a member that's stored.
#[unsafe(no_mangle)]
pub extern "C" fn give(at: u64, len: usize) -> u64 {
    STATE.with_borrow_mut(|state| {
        state.out = had(state.start + at, len.min(1 << 20));
        given(&state.out)
    })
}

/// The next piece of a member that's deflated.
#[unsafe(no_mangle)]
pub extern "C" fn next() -> u64 {
    STATE.with_borrow_mut(|state| {
        state.out.resize(PIECE, 0);
        let mut made = 0;
        while made < PIECE && let Some(inflating) = &mut state.inflate {
            let left = usize::try_from(state.packed - state.taken).unwrap_or(usize::MAX);
            let packed = had(state.start + state.taken, left.min(16 << 10));
            let did = inflate(inflating, &packed, &mut state.out[made..], MZFlush::None);
            state.taken += did.bytes_consumed as u64;
            made += did.bytes_written;
            match did.status {
                Ok(MZStatus::StreamEnd) => state.inflate = None,
                Ok(_) | Err(MZError::Buf) if did.bytes_consumed + did.bytes_written > 0 => {},
                Ok(_) | Err(MZError::Buf) => failed("deflated bytes cut short"),
                Err(_) => failed("bytes that won't inflate"),
            }
        }
        state.out.truncate(made);
        state.made += made as u64;
        if let Some(sum) = &mut state.sum {
            sum.update(&state.out);
        }
        if state.inflate.is_none() && state.sum.take().is_some_and(|sum| sum.finalize() != state.crc || state.made != state.size) {
            failed("a zip's member that isn't what its sum says");
        }
        given(&state.out)
    })
}
