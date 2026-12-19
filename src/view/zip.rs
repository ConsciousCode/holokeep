//! What's in a zip, read as it's asked for.
//!
//! A zip says what's in it at its end, so listing one reads that and no
//! more, and reading a member reads only where it is. What's read may be
//! any `Bytes`, a member of another zip too, and may be anyone's: a name
//! that would lead out of the archive is left out, what's kept of it in
//! memory is bounded, and nothing is taken to be as long as it says till
//! it's been read.
//!
//! A deflated member can only be read from its start. It's inflated a
//! piece at a time and the last few pieces are kept, so reading on costs
//! nothing extra, while going back further than those starts it again.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use flate2::{Crc, Decompress, FlushDecompress, Status};

use super::{Bytes, invalid};
use crate::unixfs::Meta;

/// The signatures a zip begins with: of a member, or of the end of one
/// that's empty.
pub const BEGINS: [&[u8]; 2] = [b"PK\x03\x04", b"PK\x05\x06"];

/// How far from its end a zip's last record can begin: its own length and
/// the longest comment.
const END_MOST: u64 = 22 + 65535;

/// The longest list of members read.
const LIST_MOST: u64 = 128 << 20;

/// The most names an archive may have, directories included.
const NAMES_MOST: usize = 1 << 20;

/// The longest path, as Linux has it; longer ones are left out.
const PATH_MOST: usize = 4096;

/// How much of a deflated member is inflated at a time.
const PIECE: usize = 256 << 10;
const PIECE_64: u64 = 256 << 10;

/// How many of those pieces are kept.
const PIECES: usize = 16;

/// How much of a deflated member is had at a time.
const TAKE: usize = 64 << 10;

/// What's in a zip.
#[derive(Debug)]
pub struct Archive {
    /// The top, then what's under it, each by its place here.
    nodes: Vec<Node>,
}

/// A name in an archive.
#[derive(Debug, Default)]
struct Node {
    under: BTreeMap<Vec<u8>, usize>,
    member: Option<Member>,
}

/// What an archive says of one of its members.
#[derive(Debug, Clone)]
pub struct Member {
    pub size: u64,
    pub meta: Meta,
    pub symlink: bool,
    dir: bool,
    /// How it's kept: 0 as it is, 8 deflated.
    method: u16,
    encrypted: bool,
    crc: u32,
    packed: u64,
    /// Where its own header is.
    header: u64,
}

/// What's at a path of an archive.
pub enum Found<'a> {
    /// A directory, with what the archive says of it, if it does.
    Directory(Option<&'a Member>),
    File(&'a Member),
}

impl Archive {
    /// What's in these bytes, or none if they don't end as a zip does.
    pub fn open(src: &dyn Bytes) -> io::Result<Option<Self>> {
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
        Self::listed(&exactly(src, at, usize::try_from(len).unwrap_or(usize::MAX))?, before).map(Some)
    }

    /// An archive, from its list of members.
    fn listed(list: &[u8], before: u64) -> io::Result<Self> {
        let mut archive = Self { nodes: vec![Node::default()] };
        let mut fields = Fields(list);
        while !fields.0.is_empty() {
            let (name, member) = entry(&mut fields, before).ok_or_else(|| invalid("a zip whose list of members can't be read".to_owned()))?;
            if let Some(path) = path(&name) {
                archive.put(&path, member)?;
            }
        }
        Ok(archive)
    }

    /// Put a member at a path. Of two, it's the later, as unpacking would
    /// leave it; what has names under it is a directory whatever it says.
    fn put(&mut self, path: &[&[u8]], member: Member) -> io::Result<()> {
        let mut at = 0_usize;
        for name in path {
            let next = self.nodes.len();
            let node = self.nodes.get_mut(at).ok_or_else(|| invalid("a zip out of order".to_owned()))?;
            at = match node.under.get(*name) {
                Some(&there) => there,
                None if next >= NAMES_MOST => return Err(invalid(format!("a zip of over {NAMES_MOST} names"))),
                None => {
                    node.under.insert(name.to_vec(), next);
                    self.nodes.push(Node::default());
                    next
                },
            };
        }
        if let Some(node) = self.nodes.get_mut(at) {
            node.member = Some(member);
        }
        Ok(())
    }

    fn node(&self, path: &[u8]) -> Option<&Node> {
        let mut node = self.nodes.first()?;
        for name in path.split(|&byte| byte == b'/').filter(|name| !name.is_empty()) {
            node = self.nodes.get(*node.under.get(name)?)?;
        }
        Some(node)
    }

    /// What's at a path, the top being an empty one.
    pub fn at(&self, path: &[u8]) -> Option<Found<'_>> {
        self.node(path).map(Node::found)
    }

    /// What's in the directory at a path, by name.
    pub fn list(&self, path: &[u8]) -> Vec<(&[u8], Found<'_>)> {
        let Some(node) = self.node(path) else {
            return Vec::new();
        };
        node.under.iter().filter_map(|(name, &at)| Some((name.as_slice(), self.nodes.get(at)?.found()))).collect()
    }

    /// How many names it has, which is about how much memory it takes.
    pub const fn names(&self) -> usize {
        self.nodes.len()
    }
}

impl Node {
    fn found(&self) -> Found<'_> {
        match &self.member {
            Some(member) if !member.dir && self.under.is_empty() => Found::File(member),
            member => Found::Directory(member.as_ref()),
        }
    }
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

    let mut member = Member {
        size: size.into(),
        meta: Meta { mode: None, mtime: dos_time(date, time).map(|seconds| (seconds, 0)) },
        symlink: false,
        dir: false,
        method,
        encrypted: flags & 1 != 0,
        crc,
        packed: packed.into(),
        header: header.into(),
    };
    read_extra(Fields(extra), (size, packed, header), &mut member);
    member.header = member.header.checked_add(before)?;
    // Some of Windows' programs write `\` between names
    if host == 0 && !name.contains(&b'/') {
        for byte in &mut name {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
    }
    member.dir = name.ends_with(b"/");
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
fn read_extra(mut extra: Fields, (size, packed, header): (u32, u32, u32), member: &mut Member) {
    while let (Some(id), Some(len)) = (extra.u16(), extra.u16()) {
        let Some(field) = extra.take(len.into()) else {
            return;
        };
        let mut field = Fields(field);
        match id {
            0x0001 => {
                for (short, long) in [(size, &mut member.size), (packed, &mut member.packed), (header, &mut member.header)] {
                    if short == u32::MAX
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
                    member.meta.mtime = Some((seconds.into(), 0));
                }
            },
            _ => {},
        }
    }
}

/// The names of a member's path, if it has any and they all stay in the
/// archive.
fn path(name: &[u8]) -> Option<Vec<&[u8]>> {
    if name.len() > PATH_MOST || name.contains(&0) {
        return None;
    }
    let names: Vec<&[u8]> = name.split(|&byte| byte == b'/').filter(|name| !name.is_empty() && *name != b".").collect();
    let stays = names.iter().all(|name| *name != b".." && name.len() <= 255);
    (stays && !names.is_empty()).then_some(names)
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

/// Exactly this many bytes.
fn exactly(src: &dyn Bytes, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    let read = src.read_at(offset, len)?;
    if read.len() == len { Ok(read) } else { Err(invalid("a zip cut short".to_owned())) }
}

/// What's kept between reads of a member, for whoever reads it next.
#[derive(Default)]
pub struct Reading {
    /// Where its bytes begin, after its own header.
    start: OnceLock<u64>,
    inflating: Mutex<Inflating>,
}

/// How far a deflated member's been inflated.
struct Inflating {
    inflate: Decompress,
    crc: Crc,
    made: u64,
    pieces: VecDeque<(u64, Arc<[u8]>)>,
}

impl Default for Inflating {
    fn default() -> Self {
        Self { inflate: Decompress::new(false), crc: Crc::new(), made: 0, pieces: VecDeque::new() }
    }
}

/// The bytes of a member, from those of its archive.
pub struct Contents<'a> {
    pub src: Box<dyn Bytes + 'a>,
    pub member: Member,
    pub reading: Arc<Reading>,
}

impl Contents<'_> {
    /// Where its bytes begin. Its own header has a length of its own.
    fn start(&self) -> io::Result<u64> {
        if let Some(&start) = self.reading.start.get() {
            return Ok(start);
        }
        let header = exactly(&*self.src, self.member.header, 30)?;
        let mut lengths = Fields(header.get(26..).unwrap_or_default());
        let (Some(name), Some(extra), true) = (lengths.u16(), lengths.u16(), header.starts_with(b"PK\x03\x04")) else {
            return Err(invalid("a zip whose member isn't where it says".to_owned()));
        };
        let start = self.member.header.saturating_add(30).saturating_add(name.into()).saturating_add(extra.into());
        Ok(*self.reading.start.get_or_init(|| start))
    }

    /// A piece of it, inflated.
    fn piece(&self, number: u64) -> io::Result<Arc<[u8]>> {
        let start = self.start()?;
        let mut inflating = self.reading.inflating.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some((_, piece)) = inflating.pieces.iter().find(|(had, _)| *had == number) {
                return Ok(Arc::clone(piece));
            }
            let next = inflating.made.div_ceil(PIECE_64);
            if next > number {
                *inflating = Inflating::default();
                continue;
            }
            // One that stopped part way, as at a block that isn't here, is
            // begun again by whoever asks next
            let piece = self.inflate(&mut inflating, start).inspect_err(|_| *inflating = Inflating::default())?;
            if inflating.pieces.len() >= PIECES {
                inflating.pieces.pop_front();
            }
            inflating.pieces.push_back((next, piece));
        }
    }

    /// The next piece, its sum checked if it's the last.
    fn inflate(&self, inflating: &mut Inflating, start: u64) -> io::Result<Arc<[u8]>> {
        let left = self.member.size.saturating_sub(inflating.made);
        let want = usize::try_from(left).unwrap_or(usize::MAX).min(PIECE);
        let mut piece = Vec::with_capacity(want);
        while piece.len() < want {
            let taken = inflating.inflate.total_in();
            let most = usize::try_from(self.member.packed.saturating_sub(taken)).unwrap_or(usize::MAX).min(TAKE);
            let packed = self.src.read_at(start.saturating_add(taken), most)?;
            let before = piece.len();
            let room = want.saturating_sub(before);
            let mut out = vec![0; room];
            let made = inflating.inflate.total_out();
            let status = inflating.inflate.decompress(&packed, &mut out, FlushDecompress::None).map_err(|e| invalid(format!("a zip's member that won't inflate: {e}")))?;
            let made = usize::try_from(inflating.inflate.total_out().saturating_sub(made)).unwrap_or(usize::MAX);
            piece.extend_from_slice(out.get(..made).unwrap_or_default());
            let stuck = made == 0 && inflating.inflate.total_in() == taken;
            if piece.len() < want && (stuck || status == Status::StreamEnd) {
                return Err(invalid("a zip's member shorter than it says".to_owned()));
            }
        }
        inflating.crc.update(&piece);
        inflating.made = inflating.made.saturating_add(crate::dag::len64(&piece));
        if inflating.made == self.member.size && inflating.crc.sum() != self.member.crc {
            return Err(invalid("a zip's member that isn't what its sum says".to_owned()));
        }
        Ok(piece.into())
    }
}

impl Bytes for Contents<'_> {
    fn size(&self) -> io::Result<u64> { Ok(self.member.size) }

    fn read_at(&self, mut offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let unsupported = |why: String| Err(io::Error::new(io::ErrorKind::Unsupported, why));
        let left = usize::try_from(self.member.size.saturating_sub(offset)).unwrap_or(usize::MAX).min(size);
        if left == 0 {
            return Ok(Vec::new());
        }
        if self.member.encrypted {
            return unsupported("a zip's member that's encrypted".to_owned());
        }
        match self.member.method {
            0 if self.member.packed != self.member.size => Err(invalid("a zip's member of two sizes".to_owned())),
            0 => exactly(&*self.src, self.start()?.saturating_add(offset), left),
            8 => {
                let mut out = Vec::new();
                while out.len() < left {
                    let piece = self.piece(offset.div_euclid(PIECE_64))?;
                    let from = piece.get(usize::try_from(offset.rem_euclid(PIECE_64)).unwrap_or(usize::MAX)..).unwrap_or_default();
                    let part = from.get(..left.saturating_sub(out.len())).unwrap_or(from);
                    if part.is_empty() {
                        return Err(invalid("a zip's member shorter than it says".to_owned()));
                    }
                    out.extend_from_slice(part);
                    offset = offset.saturating_add(crate::dag::len64(part));
                }
                Ok(out)
            },
            method => unsupported(format!("a zip's member packed by method {method}, which can't be read yet")),
        }
    }
}

#[cfg(test)]
pub mod tests;
