use std::cell::{Cell, RefCell};
use std::io::Write as _;

use super::*;
use crate::dag::len64;

/// Some bytes gzipped.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = flate2::GzBuilder::new().filename("a name").comment("said of it").extra(b"xx".to_vec()).mtime(1_600_000_000).write(Vec::new(), flate2::Compression::fast());
    out.write_all(data).expect("gzip");
    out.finish().expect("gzip")
}

/// Bytes that note how many are read, and from where first, and may be
/// missing one.
#[derive(Default)]
struct Noted {
    data: Vec<u8>,
    read: RefCell<Vec<u64>>,
    missing: Cell<Option<u64>>,
}

impl Bytes for Noted {
    fn size(&self) -> io::Result<u64> { Ok(len64(&self.data)) }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let part: Vec<u8> = self.data.iter().copied().skip(usize::try_from(offset).expect("offset")).take(size).collect();
        if self.missing.get().is_some_and(|missing| missing.checked_sub(offset).is_some_and(|into| into < len64(&part))) {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.read.borrow_mut().push(offset);
        Ok(part)
    }
}

fn contents(src: &Noted) -> Contents<'_> {
    Contents { src: Box::new(src), reading: Arc::default() }
}

fn all(src: &Noted) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    contents(src).write_to(&mut out)?;
    Ok(out)
}

fn noted(data: Vec<u8>) -> Noted {
    Noted { data, ..Noted::default() }
}

/// Lines that say where they are, so any part is told from any other.
fn lines(len: usize) -> Vec<u8> {
    (0_u32..).flat_map(|n| format!("{n} {:x}\n", n.wrapping_mul(2_654_435_761)).into_bytes()).take(len).collect()
}

#[test]
fn gzip_is_one_file_of_all_its_parts() {
    let src = noted(gzip(b"hello"));
    assert_eq!(open(&src).expect("read").expect("gzip").mtime, Some((1_600_000_000, 0)));
    assert_eq!(all(&src).expect("read"), b"hello");
    assert_eq!(contents(&src).size().expect("size"), 5);
    // One after another, an empty one among them, and what's after ignored
    for after in [b"".as_slice(), &[0; 600], b"junk"] {
        let src = noted([gzip(b"one "), gzip(b""), gzip(b"two"), after.to_vec()].concat());
        assert_eq!(all(&src).expect("read"), b"one two");
        assert_eq!(contents(&src).size().expect("size"), 7);
    }
    let empty = noted(gzip(b""));
    assert_eq!((all(&empty).expect("read"), contents(&empty).size().expect("size")), (Vec::new(), 0));
    for not in [b"".as_slice(), b"hello", b"\x1f\x8b", b"\x1f\x8b\x08\xff123456"] {
        assert!(open(&noted(not.to_vec())).expect("read").is_none());
    }
}

#[test]
fn gzip_cut_short_or_changed_is_an_error_and_never_a_panic() {
    let good = gzip(&lines(2000));
    for at in 0..good.len() {
        let cut = noted(good[..at].to_vec());
        assert!(open(&cut).map_or(true, |opened| opened.is_none()) || all(&cut).is_err(), "cut at {at}");
        let mut changed = good.clone();
        changed[at] ^= 0x10;
        let _ = all(&noted(changed));
    }
    let mut summed = good;
    let sum = summed.len() - 5;
    summed[sum] ^= 1;
    assert_eq!(all(&noted(summed)).err().map(|e| e.kind()), Some(io::ErrorKind::InvalidData));
}

/// A read goes on from the last point before it, not from the start; and
/// one that failed part way is made again from such a point.
#[test]
fn going_back_is_from_a_point_on_the_way() {
    let data = lines(12 << 20);
    let src = noted(gzip(&data));
    let gz = contents(&src);
    let len = len64(&src.data);
    *src.read.borrow_mut() = Vec::new();
    src.missing.set(Some(len - 20));
    assert_eq!(gz.size().err().map(|e| e.kind()), Some(io::ErrorKind::NotFound));
    src.missing.set(None);
    assert_eq!(gz.size().expect("size"), len64(&data));
    src.read.take();
    for at in [5 << 20, (8 << 20) - 3] {
        let read = gz.read_at(u64::try_from(at).expect("offset"), 1000).expect("read");
        assert!(read == data[at..at + 1000], "at {at}");
        let from = src.read.take().into_iter().min().expect("read again");
        assert!(from > len / 5, "from {from} of {len}");
    }
    assert_eq!(gz.read_at(0, 100).expect("read"), data[..100]);
    assert_eq!(gz.read_at(len64(&data) - 10, 100).expect("read"), data[data.len() - 10..], "fewer at the end");
    assert!(gz.read_at(len64(&data) + 10, 100).expect("read").is_empty());
}

/// However long it is, the points kept are few, and still right.
#[test]
fn points_are_few_however_long_it_is() {
    let src = noted(gzip(&vec![7; 300 << 20]));
    let gz = contents(&src);
    assert_eq!(gz.size().expect("size"), 300 << 20);
    let points = gz.reading.inflated.points();
    assert!((30..=64).contains(&points), "{points} points");
    assert_eq!(gz.read_at(200 << 20, 3).expect("read"), [7, 7, 7]);
}
