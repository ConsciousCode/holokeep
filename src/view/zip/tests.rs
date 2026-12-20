use std::cell::RefCell;
use std::io::Write as _;

use super::super::tree::Found;
use super::*;

/// A member to be put in a zip: its path, content, how it's packed (0 or
/// 8) and its Unix mode.
pub type Put<'a> = (&'a str, &'a [u8], u16, u32);

fn deflated(data: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    out.write_all(data).expect("deflate");
    out.finish().expect("deflate")
}

/// A zip as Unix's `zip` writes one, with 2021-03-04 05:06:08 as each
/// member's DOS time; with the longer records of one over 4 GiB if `long`.
pub fn zipped(puts: &[Put], long: bool) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    let (time, date) = ((5u16 << 11) | (6 << 5) | 4, (41u16 << 9) | (3 << 5) | 4);
    for &(name, data, method, mode) in puts {
        let packed = if method == 8 { deflated(data) } else { data.to_vec() };
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let name_len = u16::try_from(name.len()).expect("name").to_le_bytes();
        let at = crate::dag::len64(&out);
        let (size, stored) = (crate::dag::len64(data), crate::dag::len64(&packed));
        let short = |n: u64| if long { u32::MAX } else { u32::try_from(n).expect("short") }.to_le_bytes();
        let common = [method.to_le_bytes(), time.to_le_bytes(), date.to_le_bytes()].concat();
        // The member's own header has an extra field the list doesn't
        out.extend([b"PK\x03\x04\x14\0\0\0".as_slice(), &common, &crc.sum().to_le_bytes(), &short(stored), &short(size), &name_len, &[5, 0], name.as_bytes(), b"\xfe\xca\x01\0x", &packed].concat());
        let extra = if long { [&[1, 0, 24, 0][..], &size.to_le_bytes(), &stored.to_le_bytes(), &at.to_le_bytes()].concat() } else { Vec::new() };
        list.extend([b"PK\x01\x02\x14\x03\x14\0\0\0".as_slice(), &common, &crc.sum().to_le_bytes(), &short(stored), &short(size), &name_len, &u16::try_from(extra.len()).expect("extra").to_le_bytes(), &[0; 6], &(mode << 16).to_le_bytes(), &short(at), name.as_bytes(), &extra].concat());
    }
    let (at, len) = (crate::dag::len64(&out), crate::dag::len64(&list));
    let count = u16::try_from(puts.len()).expect("count").to_le_bytes();
    out.extend(list);
    if long {
        let end = crate::dag::len64(&out);
        out.extend([b"PK\x06\x06".as_slice(), &44u64.to_le_bytes(), &[0; 28], &len.to_le_bytes(), &at.to_le_bytes()].concat());
        out.extend([b"PK\x06\x07\0\0\0\0".as_slice(), &end.to_le_bytes(), &[1, 0, 0, 0]].concat());
    }
    let short = |n: u64| if long { u32::MAX } else { u32::try_from(n).expect("short") }.to_le_bytes();
    out.extend([b"PK\x05\x06\0\0\0\0".as_slice(), &count, &count, &short(len), &short(at), &[0, 0]].concat());
    out
}

/// A zip of these, as Unix's `zip` writes one.
pub fn zip(puts: &[Put]) -> Vec<u8> {
    zipped(puts, false)
}

/// Bytes that note what's read of them, and may be missing some.
#[derive(Default)]
struct Noted {
    data: Vec<u8>,
    read: RefCell<Vec<(u64, usize)>>,
    missing: RefCell<Option<u64>>,
}

impl Bytes for Noted {
    fn size(&self) -> io::Result<u64> { Ok(crate::dag::len64(&self.data)) }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let start = usize::try_from(offset).expect("offset").min(self.data.len());
        let part = self.data[start..].iter().copied().take(size).collect::<Vec<_>>();
        if self.missing.borrow().is_some_and(|missing| missing.checked_sub(offset).is_some_and(|into| into < crate::dag::len64(&part))) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "not here"));
        }
        self.read.borrow_mut().push((offset, part.len()));
        Ok(part)
    }
}

fn noted(data: Vec<u8>) -> Noted {
    Noted { data, ..Noted::default() }
}

fn open(src: &Noted) -> Tree {
    super::open(src).expect("read").expect("a zip")
}

fn contents<'a>(src: &'a Noted, archive: &Tree, path: &str) -> Contents<'a> {
    let Some(Found::File(member)) = archive.at(path.as_bytes()) else {
        panic!("no file at {path}");
    };
    Contents { src: Box::new(src), size: member.size, at: packed(member), reading: Arc::default() }
}

/// Where a zip has a member.
fn packed(member: &Member) -> Packed {
    let Kept::Zip(at) = &member.kept else {
        panic!("not a zip's");
    };
    at.clone()
}

fn all(contents: &dyn Bytes) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    contents.write_to(&mut out)?;
    Ok(out)
}

fn listed(archive: &Tree, path: &str) -> Vec<String> {
    archive.list(path.as_bytes()).into_iter().map(|(name, _)| String::from_utf8_lossy(name).into_owned()).collect()
}

/// Bytes that don't repeat, so deflating leaves them long.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 1u32;
    std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        u8::try_from(state >> 26).expect("six bits")
    }).take(len).collect()
}

#[test]
fn a_zip_is_its_members_by_path() {
    for long in [false, true] {
        let puts: [Put; 5] = [("a.txt", b"hello", 0, 0o100_755), ("dir/", b"", 0, 0o40_755), ("dir/b", b"packed packed packed", 8, 0o100_600), ("made/up/c", b"", 0, 0), ("link", b"dir/b", 0, 0o120_777)];
        let src = noted(zipped(&puts, long));
        let archive = open(&src);
        assert_eq!(listed(&archive, ""), ["a.txt", "dir", "link", "made"]);
        assert_eq!(listed(&archive, "made/up"), ["c"], "a directory nothing says");
        assert_eq!(all(&contents(&src, &archive, "a.txt")).expect("read"), b"hello");
        assert_eq!(all(&contents(&src, &archive, "dir/b")).expect("read"), b"packed packed packed");
        assert_eq!(all(&contents(&src, &archive, "made/up/c")).expect("read"), b"");
        let file = |path: &[u8]| match archive.at(path) {
            Some(Found::File(member)) => member.clone(),
            _ => panic!("no file"),
        };
        let a = file(b"a.txt");
        assert_eq!((a.size, a.meta.mode, a.symlink), (5, Some(0o755), false));
        // date -u -d '2021-03-04 05:06:08' +%s
        assert_eq!(a.meta.mtime, Some((1_614_834_368, 0)));
        assert!(file(b"link").symlink);
        assert!(archive.at(b"nothing").is_none() && archive.at(b"a.txt/under").is_none());
    }
}

#[test]
fn days_are_those_of_the_calendar() {
    let date = |year: u16, month: u16, day: u16| dos_time(((year - 1980) << 9) | (month << 5) | day, 0);
    // Each as `date -u -d <date> +%s` says
    assert_eq!(date(1980, 1, 1), Some(315_532_800));
    assert_eq!(date(2000, 2, 29), Some(951_782_400));
    assert_eq!(date(2024, 12, 31), Some(1_735_603_200));
    assert_eq!(date(2100, 3, 1), Some(4_107_542_400));
    assert_eq!(dos_time(0, 0), None, "no month, as some write for no date");
}

#[test]
fn what_isn_t_a_zip_is_none_and_a_broken_one_an_error() {
    for data in [b"".as_slice(), b"hello", &vec![b'P'; 70_000], b"PK\x05\x06"] {
        assert!(super::open(&noted(data.to_vec())).expect("read").is_none());
    }
    let good = zip(&[("a", b"hello", 0, 0)]);
    let mut empty = zip(&[]);
    assert!(listed(&open(&noted(empty.clone())), "").is_empty());
    empty.extend_from_slice(b"more");
    assert!(super::open(&noted(empty)).expect("read").is_some(), "with a little after it");
    // Put after something else, as a program to unpack it
    let src = noted([b"#!/bin/sh\n".as_slice(), &good].concat());
    assert_eq!(all(&contents(&src, &open(&src), "a")).expect("read"), b"hello");
    // Without its beginning, and cut at every length, it's never a panic
    assert!(super::open(&noted(good[20..].to_vec())).is_err());
    for cut in 0..good.len() {
        let _ = super::open(&noted(good[..cut].to_vec()));
        let mut changed = good.clone();
        changed[cut] ^= 0xff;
        let src = noted(changed);
        if let Ok(Some(archive)) = super::open(&src)
            && let Some(Found::File(_)) = archive.at(b"a")
        {
            let _ = all(&contents(&src, &archive, "a"));
        }
    }
}

#[test]
fn a_name_stays_in_its_archive() {
    let long = "x".repeat(300);
    let src = noted(zip(&[("../up", b"1", 0, 0), ("a/../../up", b"2", 0, 0), ("/root", b"3", 0, 0), ("./here//b", b"4", 0, 0), (&long, b"5", 0, 0), ("a\0b", b"6", 0, 0)]));
    let archive = open(&src);
    assert_eq!(listed(&archive, ""), ["here", "root"]);
    assert_eq!(listed(&archive, "here"), ["b"]);
}

/// Listing reads the end, and a member only where it is; and one that's
/// deflated is read on from where it was, not from its start each time.
#[test]
fn only_what_s_asked_for_is_read() {
    let big = noise(6_000_000);
    let src = noted(zip(&[("stored", &big, 0, 0), ("packed", &big, 8, 0)]));
    let archive = open(&src);
    let read = || src.read.take().into_iter().map(|(_, len)| len).sum::<usize>();
    assert!(read() < 70_000, "only its end");
    let stored = contents(&src, &archive, "stored");
    assert_eq!(stored.read_at(3_000_000, 10).expect("read"), big[3_000_000..3_000_010]);
    assert_eq!(read(), 40, "its header and those bytes");

    let packed = contents(&src, &archive, "packed");
    let whole = usize::try_from(packed.at.len).expect("size");
    assert_eq!(all(&packed).expect("read"), big);
    let once = read();
    assert!(once < whole * 2, "{once} read of {whole}");
    assert_eq!(packed.read_at(5_999_990, 100).expect("read"), big[5_999_990..], "fewer at the end");
    assert_eq!(packed.read_at(6_000_000, 100).expect("read"), b"");
    assert_eq!(read(), 0, "kept");
    assert_eq!(packed.read_at(1, 300_000).expect("read"), big[1..300_001], "back at its start");
}

#[test]
fn a_read_that_stopped_part_way_is_made_again() {
    let big = noise(1_000_000);
    let src = noted(zip(&[("packed", &big, 8, 0)]));
    let packed = contents(&src, &open(&src), "packed");
    *src.missing.borrow_mut() = Some(400_000);
    assert_eq!(all(&packed).err().map(|e| e.kind()), Some(io::ErrorKind::NotFound));
    *src.missing.borrow_mut() = None;
    assert_eq!(all(&packed).expect("read"), big);
}

#[test]
fn a_member_that_isn_t_what_it_says_is_an_error() {
    let src = noted(zip(&[("a", &noise(1000), 8, 0)]));
    let archive = open(&src);
    let said = |change: fn(&mut Contents)| {
        let mut contents = contents(&src, &archive, "a");
        change(&mut contents);
        all(&contents).map_err(|e| e.kind())
    };
    assert!(said(|_| ()).is_ok());
    assert_eq!(said(|member| member.at.crc ^= 1), Err(io::ErrorKind::InvalidData));
    assert_eq!(said(|member| member.size = u64::MAX), Err(io::ErrorKind::InvalidData), "longer than it is");
    assert_eq!(said(|member| member.size = 10), Err(io::ErrorKind::InvalidData), "shorter");
    assert_eq!(said(|member| member.at.header = 3), Err(io::ErrorKind::InvalidData));
    assert_eq!(said(|member| member.at.encrypted = true), Err(io::ErrorKind::Unsupported));
    assert_eq!(said(|member| member.at.method = 93), Err(io::ErrorKind::Unsupported));
}

/// One that ends just where a piece of it does is checked all the same,
/// though what's after its last byte is more than is taken at once.
#[test]
fn a_member_of_whole_pieces_is_checked() {
    let data = noise(1 << 18);
    let mut crc = flate2::Crc::new();
    crc.update(&data);
    let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    out.write_all(&data).expect("deflate");
    out.flush().expect("deflate");
    // Empty blocks, then an empty last one
    let packed = [out.get_ref().as_slice(), &b"\0\0\0\xff\xff".repeat(20_000), b"\x03\0"].concat();
    let src = noted(zip(&[("a", &packed, 0, 0)]));
    let read = |sum: u32| {
        let mut contents = contents(&src, &open(&src), "a");
        (contents.size, contents.at.method, contents.at.crc) = (crate::dag::len64(&data), 8, sum);
        all(&contents)
    };
    assert_eq!(read(crc.sum()).expect("read"), data);
    assert!(read(crc.sum() ^ 1).is_err());
}

/// A member's bytes are bytes like any other, so a zip in one is read the
/// same way.
#[test]
fn a_zip_in_a_zip_is_read_through_both() {
    let inner = zip(&[("deep", b"down here", 8, 0)]);
    let src = noted(zip(&[("inner.zip", &inner, 8, 0)]));
    let outer = contents(&src, &open(&src), "inner.zip");
    let archive = super::open(&outer).expect("read").expect("a zip");
    let Some(Found::File(member)) = archive.at(b"deep") else {
        panic!("nothing deep");
    };
    assert_eq!(all(&*member.open(Box::new(outer), Arc::default())).expect("read"), b"down here");
}
