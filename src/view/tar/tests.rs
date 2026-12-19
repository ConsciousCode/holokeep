use std::sync::Arc;

use super::*;

/// A member to be put in a tar: its path, its type, content and where it
/// links to.
pub type Put<'a> = (&'a str, u8, &'a [u8], &'a str);

/// A header, as POSIX has it, its sum right.
fn header((name, kind, data, link): &Put, change: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut header = vec![0; BLOCK];
    let mut put = |at: usize, text: &[u8]| header[at..][..text.len()].copy_from_slice(text);
    put(0, name.as_bytes());
    put(100, b"0000754\0");
    put(124, format!("{:011o}\0", data.len()).as_bytes());
    put(136, format!("{:011o}\0", 1_600_000_000).as_bytes());
    put(156, &[*kind]);
    put(157, link.as_bytes());
    put(257, b"ustar\x0000");
    change(&mut header);
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().copied().map(u32::from).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    header
}

fn padded(data: &[u8]) -> Vec<u8> {
    let mut data = data.to_vec();
    data.resize(data.len().next_multiple_of(BLOCK), 0);
    data
}

fn member(put: &Put) -> Vec<u8> {
    [header(put, |_| ()), padded(put.2)].concat()
}

fn ended(parts: &[Vec<u8>]) -> Vec<u8> {
    [parts.concat(), vec![0; 1024]].concat()
}

/// A tar of these.
pub fn tar(puts: &[Put]) -> Vec<u8> {
    ended(&puts.iter().map(member).collect::<Vec<_>>())
}

struct Held(Vec<u8>);

impl Bytes for Held {
    fn size(&self) -> io::Result<u64> { Ok(crate::dag::len64(&self.0)) }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        Ok(self.0.iter().copied().skip(usize::try_from(offset).unwrap_or(usize::MAX)).take(size).collect())
    }
}

fn opened(data: &[u8]) -> Tree {
    open(&Held(data.to_vec())).expect("read").expect("a tar")
}

fn file(tree: &Tree, path: &str) -> Member {
    match tree.at(path.as_bytes()) {
        Some(Found::File(member)) => member.clone(),
        _ => panic!("no file at {path}"),
    }
}

fn read(data: &[u8], path: &str) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    file(&opened(data), path).open(Box::new(Held(data.to_vec())), Arc::default()).write_to(&mut out)?;
    Ok(out)
}

fn listed(tree: &Tree, path: &str) -> Vec<String> {
    tree.list(path.as_bytes()).into_iter().map(|(name, _)| String::from_utf8_lossy(name).into_owned()).collect()
}

/// pax's record of a key.
fn record(key: &str, value: &str) -> Vec<u8> {
    let rest = format!(" {key}={value}\n");
    let len = (1..100_000_usize).find(|len| len.checked_sub(len.to_string().len()) == Some(rest.len())).expect("a length");
    format!("{len}{rest}").into_bytes()
}

#[test]
fn a_tar_is_its_members_by_path() {
    let big = vec![b'x'; 1300];
    let data = tar(&[
        ("./a", b'0', b"hello", ""), ("dir/", b'5', b"", ""), ("dir/big", b'0', &big, ""), ("old/", 0, b"", ""), ("dir/none", b'0', b"", ""),
        ("link", b'2', b"", "dir/big"), ("hard", b'1', b"", "./a"), ("lost", b'1', b"", "nowhere"), ("pipe", b'6', b"", ""), ("../out", b'0', b"no", ""), ("last", 0, b"end", ""),
        ("a", b'0', b"later", ""),
    ]);
    let tree = opened(&data);
    assert_eq!(listed(&tree, ""), ["a", "dir", "hard", "last", "link", "old"]);
    assert_eq!(listed(&tree, "dir"), ["big", "none"]);
    assert!(matches!(tree.at(b"old"), Some(Found::Directory(Some(_)))));
    assert_eq!(read(&data, "dir/big").expect("read"), big);
    assert_eq!(read(&data, "dir/none").expect("read"), b"");
    assert_eq!(read(&data, "last").expect("read"), b"end");
    assert_eq!(read(&data, "a").expect("read"), b"later", "as unpacking leaves it");
    assert_eq!(read(&data, "hard").expect("read"), b"hello", "what it was when linked");
    assert!(file(&tree, "link").symlink);
    assert_eq!(read(&data, "link").expect("read"), b"dir/big");
    let a = file(&tree, "a").meta;
    assert_eq!((a.mode, a.mtime), (Some(0o754), Some((1_600_000_000, 0))));
}

#[test]
fn long_names_and_numbers_are_read_both_ways() {
    let long = "d/".repeat(80) + "f";
    let gnu = ended(&[
        member(&("././@LongLink", b'L', format!("{long}\0").as_bytes(), "")), member(&("short", b'0', b"gnu", "")),
        member(&("././@LongLink", b'K', format!("{long}\0").as_bytes(), "")), member(&("to", b'2', b"", "short")),
        member(&("after", b'0', b"its own name", "")),
        [header(&("large", b'0', b"", ""), |header| {
            header[124..136].copy_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3]);
            header[136..148].copy_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe]);
        }), padded(b"big")].concat(),
    ]);
    assert_eq!(read(&gnu, &long).expect("read"), b"gnu");
    assert_eq!(read(&gnu, "to").expect("read"), long.as_bytes());
    assert_eq!(read(&gnu, "after").expect("read"), b"its own name");
    assert_eq!(read(&gnu, "large").expect("read"), b"big");
    assert_eq!(file(&opened(&gnu), "large").meta.mtime, Some((-2, 0)));

    let said = [record("path", &long), record("mtime", "1600000001.25"), record("size", "3"), record("made.up", "x")].concat();
    let pax = ended(&[
        member(&("all", b'g', &record("mtime", "-1.5"), "")),
        member(&("x", b'x', &said, "")), [header(&("short", b'0', b"", ""), |_| ()), padded(b"pax")].concat(),
        member(&("x", b'x', &record("linkpath", &long), "")), member(&("to", b'2', b"", "short")),
        header(&("in", b'0', b"", ""), |header| header[345..349].copy_from_slice(b"up/a")),
    ]);
    assert_eq!(read(&pax, &long).expect("read"), b"pax");
    assert_eq!(file(&opened(&pax), &long).meta.mtime, Some((1_600_000_001, 250_000_000)));
    assert_eq!(read(&pax, "to").expect("read"), long.as_bytes());
    assert_eq!(file(&opened(&pax), "up/a/in").meta.mtime, Some((-2, 500_000_000)), "as said of all");
}

/// A member kept without its holes is listed, at its whole size, and not
/// read as if it had none; and what's after it is found.
#[test]
fn a_member_with_holes_is_listed_and_not_read() {
    let holes = header(&("gnu", b'S', b"data", ""), |header| {
        header[482] = 1;
        header[483..495].copy_from_slice(b"00000010000\0");
        header[257..265].copy_from_slice(b"ustar  \0");
    });
    let said = [record("GNU.sparse.major", "1"), record("GNU.sparse.name", "pax"), record("GNU.sparse.realsize", "9000"), record("path", "GNUSparseFile.0/pax")].concat();
    let data = ended(&[holes, vec![0; BLOCK], padded(b"data"), member(&("x", b'x', &said, "")), member(&("y", b'0', b"map", "")), member(&("after", b'0', b"here", ""))]);
    let tree = opened(&data);
    assert_eq!(listed(&tree, ""), ["after", "gnu", "pax"]);
    assert_eq!((file(&tree, "gnu").size, file(&tree, "pax").size), (4096, 9000));
    for name in ["gnu", "pax"] {
        assert_eq!(read(&data, name).err().map(|e| e.kind()), Some(io::ErrorKind::Unsupported));
    }
    assert_eq!(read(&data, "after").expect("read"), b"here");
}

#[test]
fn what_isn_t_a_tar_is_none_and_a_broken_one_an_error() {
    for data in [b"".as_slice(), b"hello", &[b'x'; 2000], &[0; 100]] {
        assert!(open(&Held(data.to_vec())).expect("read").is_none());
    }
    assert!(listed(&opened(&[0; 10240]), "").is_empty(), "of nothing");
    let good = tar(&[("a", b'0', b"hello", ""), ("b", b'0', b"there", "")]);
    assert_eq!(listed(&opened(&good[..2048]), ""), ["a", "b"], "with no zeros at its end");
    let mut broken = good.clone();
    broken[1024] ^= 1;
    assert_eq!(open(&Held(broken)).err().map(|e| e.kind()), Some(io::ErrorKind::InvalidData), "its second header");
    assert!(read(&good[..1540], "a").is_ok_and(|read| read == b"hello"));
    assert!(read(&good[..514], "a").is_err(), "cut short");
    assert!(open(&Held(member(&("x", b'x', &vec![b' '; 2 << 20], "")))).is_err(), "more said than is read");
    // Changed anywhere, with its sum made right, it's never a panic
    for at in (0..BLOCK).filter(|at| !(148..156).contains(at)) {
        for to in [0, 0x80, 0xff, b'7', b'x', b'S', b'1'] {
            let changed = header(&("a/b", b'0', b"hello", "c"), |header| header[at] = to);
            let _ = open(&Held(ended(&[changed, padded(b"hello")])));
        }
    }
    for records in ["", " ", "5", "99 a=b\n", "0 ", "3 =", "x a=b\n", "18446744073709551615 a=b\n"] {
        Said::default().read(records.as_bytes());
    }
}
