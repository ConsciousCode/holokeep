//! What's in a zip, read as it's asked for.
//!
//! A zip says what's in it at its end, so listing one reads that and no
//! more, and reading a member reads only where it is. What's read may be
//! any `Bytes`, a member of another zip too, and may be anyone's: what's
//! kept of it in memory is bounded, and nothing is taken to be as long as
//! it says till it's been read.

use std::io;
use std::sync::Arc;

use super::inflate::Wrap;
use super::pieces::Reading;
use super::tree::{Kept, Member, Tree, path};
use super::{Bytes, exactly, invalid};
use crate::unixfs::Meta;

/// The signatures a zip begins with: of a member, or of the end of one
/// that's empty.
pub const BEGINS: [(usize, &[u8]); 2] = [(0, b"PK\x03\x04"), (0, b"PK\x05\x06")];

/// How far from its end a zip's last record can begin: its own length and
/// the longest comment.
const END_MOST: u64 = 22 + 65535;

/// The longest list of members read.
const LIST_MOST: u64 = 128 << 20;

/// Where a zip has a member, and how it's kept there.
#[derive(Debug, Clone)]
pub struct Packed {
    /// 0 as it is, 8 deflated.
    method: u16,
    encrypted: bool,
    crc: u32,
    /// How many bytes it is there.
    len: u64,
    /// Where its own header is.
    header: u64,
}

/// What's in these bytes, or none if they don't end as a zip does.
pub fn open(src: &dyn Bytes) -> io::Result<Option<Tree>> {
    let size = src.size()?;
    let tail_at = size.saturating_sub(END_MOST);
    let tail = src.read_at(tail_at, usize::try_from(END_MOST).unwrap_or(usize::MAX))?;
    let Some(end) = find_end(&tail) else {
        return Ok(None);
    };
    let end_at = tail_at.saturating_add(crate::dag::len64(tail.get(..end).unwrap_or_default()));
    let mut record = Fields(tail.get(end.saturating_add(12)..).unwrap_or_default());
    let (Some(len), Some(at)) = (record.u32(), record.u32()) else {
        return Ok(None);
    };
    let longer = if len == u32::MAX || at == u32::MAX { long_end(src, end_at)? } else { None };
    let (len, said, ends) = longer.unwrap_or_else(|| (u64::from(len), u64::from(at), end_at));
    if len > LIST_MOST {
        return Err(invalid(format!("a zip whose list of members is {len} bytes, over the {LIST_MOST} read")));
    }
    // It's right before the end. Where that isn't where it's said to
    // be, something's been put before the zip, as a program to unpack
    // it, and all it says is that much further on
    let at = ends.checked_sub(len).ok_or_else(|| invalid("a zip cut short".to_owned()))?;
    let before = at.checked_sub(said).ok_or_else(|| invalid("a zip cut short".to_owned()))?;
    listed(&exactly(src, at, usize::try_from(len).unwrap_or(usize::MAX))?, before).map(Some)
}

/// An archive, from its list of members.
fn listed(list: &[u8], before: u64) -> io::Result<Tree> {
    let mut tree = Tree::default();
    let mut fields = Fields(list);
    while !fields.0.is_empty() {
        let (name, member) = entry(&mut fields, before).ok_or_else(|| invalid("a zip whose list of members can't be read".to_owned()))?;
        if let Some(path) = path(&name) {
            tree.put(&path, member)?;
        }
    }
    Ok(tree)
}

/// Little-endian fields, taken one after another.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u16(&mut self) -> Option<u16> { self.array().map(u16::from_le_bytes) }
    fn u32(&mut self) -> Option<u32> { self.array().map(u32::from_le_bytes) }
    fn u64(&mut self) -> Option<u64> { self.array().map(u64::from_le_bytes) }
}

/// Where the last record begins in a zip's last bytes: the last place its
/// signature is, and its comment goes no further than the end.
fn find_end(tail: &[u8]) -> Option<usize> {
    (0..=tail.len().checked_sub(22)?).rev().find(|&at| {
        let Some(record) = tail.get(at..) else {
            return false;
        };
        let comment = record.get(20..).and_then(|rest| Fields(rest).u16());
        record.starts_with(b"PK\x05\x06") && comment.is_some_and(|comment| usize::from(comment).saturating_add(22) <= record.len())
    })
}

/// The list's length, where it's said to be and where it ends, from the
/// longer record a zip over 4 GiB has, if there's one before the end.
fn long_end(src: &dyn Bytes, end: u64) -> io::Result<Option<(u64, u64, u64)>> {
    let Some(locator_at) = end.checked_sub(20) else {
        return Ok(None);
    };
    let locator = exactly(src, locator_at, 20)?;
    if !locator.starts_with(b"PK\x06\x07") {
        return Ok(None);
    }
    // Right before its locator, if it's as long as it is unextended, else
    // where that says
    let said = locator.get(8..).and_then(|rest| Fields(rest).u64());
    for at in [locator_at.checked_sub(56), said].into_iter().flatten() {
        let record = src.read_at(at, 56)?;
        if record.len() == 56 && record.starts_with(b"PK\x06\x06") {
            let mut fields = Fields(record.get(40..).unwrap_or_default());
            if let (Some(len), Some(list)) = (fields.u64(), fields.u64()) {
                return Ok(Some((len, list, at)));
            }
        }
    }
    Err(invalid("a zip over 4 GiB whose end can't be read".to_owned()))
}

/// One entry of the list of members.
fn entry(fields: &mut Fields, before: u64) -> Option<(Vec<u8>, Member)> {
    if fields.take(4)? != b"PK\x01\x02" {
        return None;
    }
    let host = fields.u16()?.to_be_bytes()[0];
    fields.u16()?;
    let (flags, method, time, date, crc) = (fields.u16()?, fields.u16()?, fields.u16()?, fields.u16()?, fields.u32()?);
    let (packed, size) = (fields.u32()?, fields.u32()?);
    let (name, extra, comment) = (fields.u16()?, fields.u16()?, fields.u16()?);
    fields.take(4)?;
    let (attributes, header) = (fields.u32()?, fields.u32()?);
    let mut name = fields.take(name.into())?.to_vec();
    let extra = fields.take(extra.into())?;
    fields.take(comment.into())?;

    let mut at = Packed { method, encrypted: flags & 1 != 0, crc, len: packed.into(), header: header.into() };
    let mut long = u64::from(size);
    let mut mtime = dos_time(date, time).map(|seconds| (seconds, 0));
    read_extra(Fields(extra), (size, &mut long), &mut at, &mut mtime);
    at.header = at.header.checked_add(before)?;
    // Some of Windows' programs write `\` between names
    if host == 0 && !name.contains(&b'/') {
        for byte in &mut name {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
    }
    let dir = name.ends_with(b"/");
    let mut member = Member { size: long, meta: Meta { mode: None, mtime }, symlink: false, dir, kept: Kept::Zip(at) };
    // Made on Unix, or a Mac's, so it says a mode
    let mode = attributes >> 16;
    if matches!(host, 3 | 19) && mode != 0 {
        member.symlink = mode & 0o170_000 == 0o120_000;
        member.meta.mode = (!member.dir).then_some(mode & 0o777);
    }
    Some((name, member))
}

/// What the extra fields of an entry say: what's over 4 GiB, each only if
/// its own field is full, and its mtime in UTC.
fn read_extra(mut extra: Fields, (size, long): (u32, &mut u64), at: &mut Packed, mtime: &mut Option<(i64, u32)>) {
    let (packed, header) = (at.len, at.header);
    while let (Some(id), Some(len)) = (extra.u16(), extra.u16()) {
        let Some(field) = extra.take(len.into()) else {
            return;
        };
        let mut field = Fields(field);
        match id {
            0x0001 => {
                for (short, long) in [(size.into(), &mut *long), (packed, &mut at.len), (header, &mut at.header)] {
                    if short == u64::from(u32::MAX)
                        && let Some(said) = field.u64()
                    {
                        *long = said;
                    }
                }
            },
            0x5455 => {
                if field.take(1).is_some_and(|flags| flags.first().is_some_and(|flags| flags & 1 != 0))
                    && let Some(seconds) = field.array().map(i32::from_le_bytes)
                {
                    *mtime = Some((seconds.into(), 0));
                }
            },
            _ => {},
        }
    }
}

/// A date and time as DOS kept them, in seconds since 1970. They're in
/// whatever zone the zip was made in, which it doesn't say, so they're
/// taken as UTC: the same on every machine.
fn dos_time(date: u16, time: u16) -> Option<i64> {
    let (date, time) = (i64::from(date), i64::from(time));
    let (year, month, day) = ((date >> 9).checked_add(1980)?, (date >> 5) & 15, date & 31);
    if !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    // Days from 1970-01-01, years taken to begin in March so that a leap
    // day is the last of one
    let (year, month) = if month > 2 { (year, month.checked_sub(3)?) } else { (year.checked_sub(1)?, month.checked_add(9)?) };
    let leaps = year.div_euclid(4).checked_sub(year.div_euclid(100))?.checked_add(year.div_euclid(400))?;
    let into = month.checked_mul(153)?.checked_add(2)?.div_euclid(5);
    let days = year.checked_mul(365)?.checked_add(leaps)?.checked_add(into)?.checked_add(day)?.checked_sub(719_469)?;
    let seconds = (time >> 11).checked_mul(3600)?.checked_add(((time >> 5) & 63).checked_mul(60)?)?.checked_add((time & 31).checked_mul(2)?)?;
    days.checked_mul(86400)?.checked_add(seconds)
}

/// The bytes of a member, from those of its zip.
pub struct Contents<'a> {
    pub src: Box<dyn Bytes + 'a>,
    pub size: u64,
    pub at: Packed,
    pub reading: Arc<Reading>,
}

impl Contents<'_> {
    /// Where its bytes begin. Its own header has a length of its own.
    fn start(&self) -> io::Result<u64> {
        if let Some(&start) = self.reading.start.get() {
            return Ok(start);
        }
        let header = exactly(&*self.src, self.at.header, 30)?;
        let mut lengths = Fields(header.get(26..).unwrap_or_default());
        let (Some(name), Some(extra), true) = (lengths.u16(), lengths.u16(), header.starts_with(b"PK\x03\x04")) else {
            return Err(invalid("a zip whose member isn't where it says".to_owned()));
        };
        let start = self.at.header.saturating_add(30).saturating_add(name.into()).saturating_add(extra.into());
        Ok(*self.reading.start.get_or_init(|| start))
    }
}

impl Bytes for Contents<'_> {
    fn size(&self) -> io::Result<u64> { Ok(self.size) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let unsupported = |why: String| Err(io::Error::new(io::ErrorKind::Unsupported, why));
        let left = usize::try_from(self.size.saturating_sub(offset)).unwrap_or(usize::MAX).min(size);
        if left == 0 {
            return Ok(Vec::new());
        }
        if self.at.encrypted {
            return unsupported("a zip's member that's encrypted".to_owned());
        }
        match self.at.method {
            0 if self.at.len != self.size => Err(invalid("a zip's member of two sizes".to_owned())),
            0 => exactly(&*self.src, self.start()?.saturating_add(offset), left),
            8 => {
                let wrap = Wrap::Raw { start: self.start()?, packed: self.at.len, size: self.size, crc: self.at.crc };
                let read = self.reading.inflated.read_at(&*self.src, &wrap, offset, left)?;
                if read.len() == left { Ok(read) } else { Err(invalid("a zip's member shorter than it says".to_owned())) }
            },
            method => unsupported(format!("a zip's member packed by method {method}, which can't be read yet")),
        }
    }
}

#[cfg(test)]
pub mod tests;
