//! What's in a tar, as `tar` has written them since 1979.
//!
//! A tar has no list of what's in it, only each member after the last with
//! a header before it, so all of the headers are read to list one, and what
//! lies between them isn't, where it can be skipped. The longer names,
//! sizes and times of GNU's and of POSIX's (pax) are read.

use std::io;

use super::tree::{Found, Kept, Member, Tree, path};
use super::{Bytes, exactly, invalid};
use crate::unixfs::Meta;

/// What a tar has partway through its first header, but for the oldest.
pub const BEGINS: [(usize, &[u8]); 1] = [(257, b"ustar")];

/// The length everything in it is padded to.
const BLOCK: usize = 512;
const BLOCK_64: u64 = 512;

/// The longest a long name, or what pax says of a member, may be.
const SAID_MOST: u64 = 1 << 20;

/// The most bytes of names and of where links go, in all.
const NAMES_MOST: usize = 128 << 20;

/// What's said of a member before its own header, or, by pax, of all that
/// come after.
#[derive(Debug, Default, Clone)]
struct Said {
    path: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
    size: Option<u64>,
    mtime: Option<(i64, u32)>,
    /// Its size with its holes, if it's kept without them.
    sparse: Option<u64>,
}

/// What's in these bytes, or none if they don't begin as a tar does.
pub fn open(src: &dyn Bytes) -> io::Result<Option<Tree>> {
    let mut tree = Tree::default();
    let (mut at, mut names) = (0_u64, 0_usize);
    let (mut all, mut next) = (Said::default(), Said::default());
    loop {
        let header = src.read_at(at, BLOCK)?;
        // It ends with zeros, or where it stops
        if at > 0 && header.is_empty() || header.len() == BLOCK && header.iter().all(|&byte| byte == 0) {
            return Ok(Some(tree));
        }
        if !is_header(&header) {
            return if at == 0 { Ok(None) } else { Err(invalid(format!("a tar with no header at {at}, where one should be"))) };
        }
        let kind = header.get(156).copied().unwrap_or_default();
        let len = next.size.or(all.size).filter(|_| !matches!(kind, b'L' | b'K' | b'x' | b'X' | b'g')).map_or_else(|| size(&header), Ok)?;
        let data = at.saturating_add(BLOCK_64);
        let mut after = data;
        match kind {
            b'L' => next.path = Some(text(said(src, data, len)?)),
            b'K' => next.link = Some(text(said(src, data, len)?)),
            b'x' | b'X' => next.read(&said(src, data, len)?),
            b'g' => all.read(&said(src, data, len)?),
            // A volume's label, and what only backups have
            b'V' | b'M' | b'N' => next = Said::default(),
            kind => {
                let said = std::mem::take(&mut next).over(&all);
                if kind == b'S' {
                    after = past_holes(src, &header, after)?;
                }
                let (name, member) = member(&tree, &header, said, (kind, after, len));
                names = names.saturating_add(name.len());
                if names > NAMES_MOST {
                    return Err(invalid(format!("a tar with over {NAMES_MOST} bytes of names")));
                }
                if let (Some(path), Some(member)) = (path(&name), member) {
                    if let Kept::Here(target) = &member.kept {
                        names = names.saturating_add(target.len());
                    }
                    tree.put(&path, member)?;
                }
            },
        }
        // Links, devices and pipes have nothing after them, whatever
        // they say
        let len = if matches!(kind, b'1'..=b'4' | b'6') { 0 } else { len };
        at = after.saturating_add(len.div_ceil(BLOCK_64).saturating_mul(BLOCK_64));
    }
}

/// What a header says of a member, and its name. None for a device or a
/// pipe, and for a hard link to what isn't there before it.
fn member(tree: &Tree, header: &[u8], said: Said, (kind, data, len): (u8, u64, u64)) -> (Vec<u8>, Option<Member>) {
    let posix = field(header, 257, 6) == b"ustar\0";
    let name = said.path.unwrap_or_else(|| {
        let (before, name) = (until_zero(field(header, 345, 155)), until_zero(field(header, 0, 100)));
        if posix && !before.is_empty() { [before, b"/", name].concat() } else { name.to_vec() }
    });
    let target = || said.link.clone().unwrap_or_else(|| until_zero(field(header, 157, 100)).to_vec());
    let mode = number(field(header, 100, 8)).and_then(|mode| u32::try_from(mode & 0o777).ok());
    let mtime = said.mtime.or_else(|| number(field(header, 136, 12)).map(|seconds| (seconds, 0)));
    let of = |size, kept| Member { size, meta: Meta { mode, mtime }, symlink: false, dir: false, kept };
    let member = match kind {
        b'1' => path(&target()).and_then(|path| match tree.at(&path.join(&b'/')) {
            Some(Found::File(member)) => Some(member.clone()),
            _ => None,
        }),
        b'2' => {
            let target = target();
            Some(Member { symlink: true, ..of(crate::dag::len64(&target), Kept::Here(target.into())) })
        },
        b'3' | b'4' | b'6' => None,
        b'5' | b'D' => Some(Member { dir: true, meta: Meta { mode: None, mtime }, ..of(0, Kept::At(data)) }),
        b'S' => Some(of(number(field(header, 483, 12)).and_then(|size| u64::try_from(size).ok()).unwrap_or(len), Kept::Unread("a tar's member with holes"))),
        // The oldest say a directory only by its name
        _ if name.ends_with(b"/") => Some(Member { dir: true, meta: Meta { mode: None, mtime }, ..of(0, Kept::At(data)) }),
        _ => Some(said.sparse.map_or_else(|| of(len, Kept::At(data)), |size| of(size, Kept::Unread("a tar's member with holes")))),
    };
    (name, member)
}

impl Said {
    /// This, with what it doesn't say as said of all.
    fn over(self, all: &Self) -> Self {
        Self {
            path: self.path.or_else(|| all.path.clone()),
            link: self.link.or_else(|| all.link.clone()),
            size: self.size.or(all.size),
            mtime: self.mtime.or(all.mtime),
            sparse: self.sparse.or(all.sparse),
        }
    }

    /// Take in pax's records: each its own length, a space, `key=value` and
    /// a newline. What isn't known is passed over.
    fn read(&mut self, mut records: &[u8]) {
        while let Some(space) = records.iter().position(|&byte| byte == b' ') {
            let len = records.get(..space).and_then(|len| std::str::from_utf8(len).ok()?.parse::<usize>().ok());
            let Some((record, rest)) = len.and_then(|len| records.split_at_checked(len)) else {
                return;
            };
            records = rest;
            let record = record.get(space.saturating_add(1)..).and_then(|record| record.strip_suffix(b"\n"));
            let Some((key, value)) = record.and_then(|record| record.split_at_checked(record.iter().position(|&byte| byte == b'=')?)) else {
                return;
            };
            let value = value.get(1..).unwrap_or_default();
            let text = std::str::from_utf8(value).unwrap_or_default();
            match key {
                b"path" if self.sparse.is_none() || self.path.is_none() => self.path = Some(value.to_vec()),
                b"GNU.sparse.name" => self.path = Some(value.to_vec()),
                b"linkpath" => self.link = Some(value.to_vec()),
                b"size" => self.size = text.parse().ok(),
                b"mtime" => self.mtime = time(text),
                b"GNU.sparse.realsize" | b"GNU.sparse.size" => self.sparse = text.parse().ok(),
                _ => {},
            }
        }
    }
}

/// A time in seconds, perhaps with a fraction.
fn time(text: &str) -> Option<(i64, u32)> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let seconds: i64 = whole.parse().ok()?;
    let nanos: u32 = format!("{part:0<9}").get(..9)?.parse().ok()?;
    // Before 1970, a fraction counts back from it
    if whole.starts_with('-') && nanos > 0 {
        return Some((seconds.checked_sub(1)?, 1_000_000_000_u32.checked_sub(nanos)?));
    }
    Some((seconds, nanos))
}

/// Whether it's a header: its sum is of its own bytes, its own place taken
/// as spaces. Some once summed them as signed.
fn is_header(header: &[u8]) -> bool {
    let Some(said) = number(field(header, 148, 8)).filter(|_| header.len() == BLOCK) else {
        return false;
    };
    let bytes = || header.iter().enumerate().map(|(at, &byte)| if (148..156).contains(&at) { b' ' } else { byte });
    said == bytes().map(i64::from).sum::<i64>() || said == bytes().map(|byte| i64::from(byte.cast_signed())).sum::<i64>()
}

/// How much comes after a header, as it says.
fn size(header: &[u8]) -> io::Result<u64> {
    number(field(header, 124, 12)).and_then(|size| u64::try_from(size).ok()).ok_or_else(|| invalid("a tar's member of no size that can be read".to_owned()))
}

/// Past the rest of a list of holes, for one too long for its header.
fn past_holes(src: &dyn Bytes, header: &[u8], mut at: u64) -> io::Result<u64> {
    let mut more = header.get(482).is_some_and(|&more| more != 0);
    while more {
        more = exactly(src, at, BLOCK)?.get(504).is_some_and(|&more| more != 0);
        at = at.saturating_add(BLOCK_64);
    }
    Ok(at)
}

/// What's said of the member after it, which must be short.
fn said(src: &dyn Bytes, at: u64, len: u64) -> io::Result<Vec<u8>> {
    if len > SAID_MOST {
        return Err(invalid(format!("a tar that says {len} bytes of a member, over the {SAID_MOST} read")));
    }
    exactly(src, at, usize::try_from(len).unwrap_or(usize::MAX))
}

fn text(mut said: Vec<u8>) -> Vec<u8> {
    said.truncate(until_zero(&said).len());
    said
}

fn until_zero(field: &[u8]) -> &[u8] {
    field.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn field(header: &[u8], at: usize, len: usize) -> &[u8] {
    header.get(at..at.saturating_add(len)).unwrap_or_default()
}

/// A number: octal digits, or, if its first bit's set, GNU's way with what's
/// too long for those, its bits.
fn number(field: &[u8]) -> Option<i64> {
    let first = *field.first()?;
    if first & 0x80 != 0 {
        let start = if first & 0x40 != 0 { -1 } else { 0 };
        return field.iter().enumerate().try_fold(start, |so_far: i64, (at, &byte)| {
            let byte = if at == 0 && start == 0 { byte & 0x7f } else { byte };
            so_far.checked_mul(256)?.checked_add(byte.into())
        });
    }
    let text = std::str::from_utf8(until_zero(field)).ok()?.trim();
    if text.is_empty() { Some(0) } else { i64::from_str_radix(text, 8).ok().filter(|number| *number >= 0) }
}

#[cfg(test)]
pub mod tests;
