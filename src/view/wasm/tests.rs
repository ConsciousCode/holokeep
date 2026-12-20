use std::cell::Cell;
use std::io::Write as _;

use super::super::tree::Found;
use super::super::zip::{self, tests::{Put, zipped}};
use super::*;

thread_local! {
    /// Whether programs here are compiled before they're run.
    static COMPILED: Cell<bool> = const { Cell::new(false) };
}

/// The view of bzip2 that's built in `views/`.
pub const BZ2: &[u8] = include_bytes!("../../../views/bz2.wasm");

pub fn bzip2(data: &[u8]) -> Vec<u8> {
    let mut out = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    out.write_all(data).expect("pack");
    out.finish().expect("pack")
}

/// Bytes, one read of which may fail, as a block that isn't here does.
struct Held<'a>(&'a [u8], &'a Cell<Option<u64>>);

impl Bytes for Held<'_> {
    fn size(&self) -> io::Result<u64> { Ok(len64(self.0)) }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        if self.1.get().is_some_and(|missing| offset >= missing) {
            self.1.set(None);
            return Err(io::ErrorKind::NotFound.into());
        }
        let from = self.0.get(usize::try_from(offset).expect("small")..).unwrap_or_default();
        Ok(from[..size.min(from.len())].to_vec())
    }
}

fn program(bytes: &[u8]) -> io::Result<Arc<Program>> {
    let program = Program::load(crate::claim::tag("a view").expect("cid"), bytes, None)?;
    #[cfg(feature = "compile")]
    if COMPILED.get() {
        program.compiled.compile();
    }
    Ok(Arc::new(program))
}

fn contents<'a>(program: &Arc<Program>, data: &'a [u8], missing: &'a Cell<Option<u64>>) -> Contents<'a> {
    Contents { src: Box::new(Held(data, missing)), of: Asked::file(program, Way::InOrder), reading: Arc::default() }
}

const ABOUT: &str = r#"interface = 1\ngives = \"file\""#;

/// Opens anything, as a file made in order.
const OPENS: &str = r#"(func (export "open") (result i32) i32.const 1)"#;

/// A program of these functions, saying this of itself.
fn made(about: &str, functions: &str) -> io::Result<Arc<Program>> {
    program(&wat::parse_str(format!(
        r#"(module (@custom "hk-view" "{about}")
            (import "hk" "read" (func $read (param i64 i32 i32) (result i32)))
            (import "hk" "size" (func $size (result i64)))
            (import "hk" "fail" (func $fail (param i32 i32)))
            (memory (export "memory") 1) {functions})"#
    )).expect("wat"))
}

/// Words that pack to about a fifth, as text does.
fn words(len: usize) -> Vec<u8> {
    let mut seed = 1_u32;
    let mut out = Vec::new();
    while out.len() < len {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        out.extend_from_slice(format!("{} ", seed >> 20).as_bytes());
    }
    out.truncate(len);
    out
}

#[test]
fn bzip2_is_one_file_of_all_its_runs_read_from_anywhere() {
    let data = words(9 << 20);
    let (first, second) = data.split_at(5 << 20);
    // Two runs, and what's no run after them
    let packed = [bzip2(first), bzip2(second), b"anything".to_vec()].concat();
    let program = program(BZ2).expect("program");
    assert_eq!(program.begins(), [(0, b"BZh".to_vec())]);
    let missing = Cell::new(Some(1 << 20));
    let bz2 = contents(&program, &packed, &missing);
    assert!(matches!(program.open(&Held(&packed, &Cell::new(None))), Ok(Some(Opened::File(_, Way::InOrder)))));
    assert_eq!(bz2.size().expect_err("not all here").kind(), io::ErrorKind::NotFound);
    assert_eq!(bz2.size().expect("size"), len64(&data), "read again, once it is");
    for at in [0_usize, 8 << 20, (5 << 20) - 50, 3, 4 << 20, (9 << 20) - 10] {
        let read = bz2.read_at(u64::try_from(at).expect("small"), 100).expect("read");
        assert!(read == data[at..data.len().min(at.saturating_add(100))], "from {at}");
    }
    assert_eq!(bz2.read_at(len64(&data), 100).expect("past the end"), b"");
    assert_eq!(bz2.reading.ran.points(), 2, "to go back to: at 4 and 8 MiB");
}

#[test]
fn bzip2_cut_short_or_changed_is_an_error() {
    let program = program(BZ2).expect("program");
    let missing = Cell::new(None);
    let good = bzip2(&words(50_000));
    assert_eq!(contents(&program, &bzip2(b""), &missing).size().expect("empty"), 0);
    for cut in [good.len() - 1, good.len() / 2, 12] {
        let e = contents(&program, &good[..cut], &missing).size().expect_err("cut short");
        assert_eq!(e.to_string(), "bzip2 cut short", "at {cut}");
    }
    let mut changed = good;
    let middle = changed.len() / 2;
    changed[middle] ^= 1;
    assert!(contents(&program, &changed, &missing).size().is_err());
    for not in [&b"BZh9 and so on"[..], b"BZ", b"", b"words"] {
        assert!(program.open(&Held(not, &missing)).expect("open").is_none());
    }
}

/// What a program says or does wrong is an error, and stops it.
#[test]
fn a_program_that_s_wrong_is_stopped() {
    let missing = Cell::new(None);
    let ends = r#"(func (export "next") (result i64) i64.const 0)"#;
    let loads = |about: &str| made(about, ends).map(|_| ()).map_err(|e| e.to_string());
    assert!(loads(ABOUT).is_ok());
    for (about, why) in [
        (ABOUT.replace('1', "2"), "newer hk"),
        (ABOUT.replace("file", "sound"), "newer hk"),
        ("words".to_owned(), "TOML"),
        (format!(r#"{ABOUT}\nbegins = [{{ at = 0, hex = \"xy\" }}]"#), "no hex"),
    ] {
        assert!(loads(&about).expect_err("refused").contains(why), "{about}");
    }
    assert!(program(b"no program").is_err());
    assert!(program(&wat::parse_str("(module)").expect("wat")).expect_err("no section").to_string().contains("no `hk-view`"));

    let opens = |open: &str| made(ABOUT, &format!(r#"{ends} (func (export "open") (result i32) {open})"#)).expect("program").open(&Held(b"some bytes", &missing)).map(|opened| opened.is_some()).map_err(|e| e.to_string());
    assert_eq!(opens("i32.const 1"), Ok(true));
    assert_eq!(opens("(i64.eq (call $size) (i64.const 10))"), Ok(true));
    for (open, why) in [
        ("(loop $on (br $on)) i32.const 1", "too long"),
        ("unreachable", "unreachable"),
        ("i32.const 3", "in no way known"),
        ("(call $read (i64.const 0) (i32.const 65530) (i32.const 7))", "memory it hasn't got"),
        ("(call $read (i64.const 0) (i32.const -1) (i32.const -1))", "memory it hasn't got"),
        ("(drop (call $read (i64.const 0) (i32.const 0) (i32.const 4))) (call $fail (i32.const 0) (i32.const 4)) i32.const 1", "some"),
        ("(call $fail (i32.const -1) (i32.const 4)) i32.const 1", "a view failed"),
    ] {
        let said = opens(open).expect_err(open);
        assert!(said.contains(why), "{open}: {said}");
    }
    // More memory than it may have isn't given
    assert_eq!(opens("(i32.eq (memory.grow (i32.const 3000)) (i32.const -1))"), Ok(true));

    let gives = |next: &str| contents(&made(ABOUT, &format!(r#"{OPENS} (func (export "next") (result i64) {next})"#)).expect("program"), b"", &missing).size().map_err(|e| e.to_string());
    assert!(gives("i64.const 0xffffffff00000001").expect_err("no memory").contains("memory it hasn't got"));
    // One that never ends runs out, however much it gives
    let endless = made(ABOUT, r#"(func (export "next") (result i64) i64.const 0x10000)"#).expect("program");
    let mut running = Running::new(&endless, 1 << 16).expect("run");
    let ended = (0..100_000).find_map(|_| running.piece(&Held(b"", &missing), &Asked::file(&endless, Way::InOrder)).err()).expect("an end");
    assert!(ended.to_string().contains("too long"));
    // Nor is it given anything else to call
    let asks = program(&wat::parse_str(format!(r#"(module (@custom "hk-view" "{ABOUT}") (import "wasi_snapshot_preview1" "fd_write" (func (param i32))) (memory (export "memory") 1) {ends})"#)).expect("wat")).expect("program");
    assert!(asks.open(&Held(b"", &missing)).is_err());
}

/// One that keeps some of how it's got on out of its memory, and says
/// nothing of resuming, is run from its start to go back.
#[test]
fn a_program_is_gone_back_to_only_if_it_says_so() {
    let missing = Cell::new(None);
    // Each piece is 64 KiB of the next number, which is a global's
    let counts = r#"(global $n (mut i32) (i32.const 0)) (func (export "next") (result i64)
        (if (i32.eq (global.get $n) (i32.const 150)) (then (return (i64.const 0))))
        (memory.fill (i32.const 0) (global.get $n) (i32.const 65536))
        (global.set $n (i32.add (global.get $n) (i32.const 1)))
        i64.const 65536)"#;
    let counted = made(ABOUT, &format!("{OPENS} {counts}")).expect("program");
    let given = contents(&counted, b"", &missing);
    assert_eq!(given.size().expect("size"), 150 << 16);
    assert_eq!(given.read_at(70 << 16, 1).expect("read"), [70]);
    assert_eq!(given.read_at(5 << 16, 1).expect("read"), [5]);
    assert_eq!(given.reading.ran.points(), 0);
}

/// The zip view of `tests/views/`.
const ZIP: &[u8] = include_bytes!("../../../tests/views/zip.wasm");

/// All there is in a tree, in text: each path, what's said of it, and what
/// it holds or that it can't be read.
fn told(tree: &Tree, src: &[u8], path: &[u8], out: &mut Vec<String>) {
    let missing = Cell::new(None);
    for (name, found) in tree.list(path) {
        let path = crate::view::through::below(path, name);
        let said = match found {
            Found::Directory(member) => {
                told(tree, src, &path, out);
                format!("directory {:?}", member.map(|member| member.meta))
            },
            Found::File(member) => {
                let mut held = Vec::new();
                let read = member.open(Box::new(Held(src, &missing)), Arc::default()).write_to(&mut held).is_ok();
                format!("{} of {}, {:?}: {:?}", if member.symlink { "symlink" } else { "file" }, member.size, member.meta, read.then(|| (held.len(), crc32fast::hash(&held))))
            },
        };
        out.push(format!("{:?} {said}", String::from_utf8_lossy(&path)));
    }
}

/// What a zip comes to, or none if it's no zip, or why it can't be read.
fn tree_told(opened: io::Result<Option<Tree>>, src: &[u8]) -> Result<Option<Vec<String>>, ()> {
    let mut out = Vec::new();
    let tree = opened.map_err(|_| ())?;
    Ok(tree.map(|tree| {
        told(&tree, src, b"", &mut out);
        out
    }))
}

fn tree_of(program: &Arc<Program>, src: &[u8]) -> io::Result<Option<Tree>> {
    Ok(program.open(&Held(src, &Cell::new(None)))?.and_then(|opened| match opened {
        Opened::Tree(tree) => Some(tree),
        Opened::File(..) => None,
    }))
}

/// A zip read by a program is what it is read by hk itself: whole, put
/// after something else, cut short, or with any byte of it changed.
#[test]
fn a_zip_is_the_same_by_a_program_as_by_hk() { same_by_both(false) }

#[test]
fn a_zip_with_long_records_is_the_same_by_both() { same_by_both(true) }

fn same_by_both(over: bool) {
    let program = program(ZIP).expect("program");
    assert!(!program.is_file());
    let long = words(700_000);
    let puts: [Put; 9] = [
        ("a.txt", b"hello", 0, 0o100_755), ("dir/", b"", 0, 0o40_755), ("dir/b", b"packed packed packed", 8, 0o100_600), ("made/up/c", b"", 8, 0),
        ("link", b"dir/b", 0, 0o120_777), ("../out", b"1", 0, 0), ("dir/b", b"the later", 8, 0), ("what", b"unknown", 93, 0), ("a.txt/under", b"", 0, 0),
    ];
    let same = |src: &[u8], what: &str| {
        let ours = tree_told(zip::open(&Held(src, &Cell::new(None))), src);
        let theirs = tree_told(tree_of(&program, src), src);
        if let (Ok(Some(ours)), Ok(Some(theirs))) = (&ours, &theirs) {
            let differ: Vec<_> = ours.iter().filter(|said| !theirs.contains(said)).chain(theirs.iter().filter(|said| !ours.contains(said))).collect();
            assert!(differ.is_empty(), "{what}: {differ:#?}");
        }
        assert_eq!(theirs, ours, "{what}");
        ours
    };
    let all = zipped(&puts, over);
    assert_eq!(same(&all, "whole").expect("read").expect("a zip").len(), 9);
    let big = zipped(&[("long", &long, 8, 0), ("stored", &long, 0, 0)], over);
    let big = same(&[b"#!/bin/sh\n", &big[..]].concat(), "after something").expect("read").expect("a zip");
    assert!(big.iter().all(|said| said.contains("Some(") && !said.ends_with("None")), "{big:?}");
    for at in 0..all.len() {
        let _ = same(&all[..at], "cut short");
        let mut changed = all.clone();
        changed[at] ^= 0x41;
        let _ = same(&changed, &format!("changed at {at}"));
    }
}

/// Bytes, and how many have been read.
struct Counted<'a>(Held<'a>, &'a Cell<usize>);
impl Bytes for Counted<'_> {
    fn size(&self) -> io::Result<u64> { self.0.size() }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let read = self.0.read_at(offset, size)?;
        self.1.set(self.1.get().saturating_add(read.len()));
        Ok(read)
    }
}

/// What's stored is read from anywhere without what's before it, and a read
/// that stopped for a block that isn't here is made again.
#[test]
fn a_file_read_from_anywhere_reads_only_what_s_asked_for() {
    let program = program(ZIP).expect("program");
    let long = words(3 << 20);
    let src = zipped(&[("stored", &long, 0, 0)], false);
    let tree = tree_of(&program, &src).expect("open").expect("a zip");
    let Some(Found::File(member)) = tree.at(b"stored") else { panic!("no file") };
    let reads = Cell::new(0_usize);
    let missing = Cell::new(None);
    let file = member.open(Box::new(Counted(Held(&src, &missing), &reads)), Arc::default());
    assert_eq!(file.read_at(2 << 20, 100).expect("read"), long[2 << 20..(2 << 20) + 100]);
    reads.set(0);
    missing.set(Some(0));
    assert_eq!(file.read_at(1 << 20, 50).expect_err("not here").kind(), io::ErrorKind::NotFound);
    assert_eq!(file.read_at(1 << 20, 50).expect("now it is"), long[1 << 20..(1 << 20) + 50]);
    reads.set(0);
    assert_eq!(file.read_at(9, 2 << 20).expect("more than it gives at once"), long[9..(2 << 20) + 9]);
    assert_eq!(reads.get(), 2 << 20, "and no more");
    assert_eq!(file.read_at((3 << 20) - 5, 100).expect("the end"), long[(3 << 20) - 5..]);
    assert_eq!(file.read_at(3 << 20, 1).expect("past it"), b"");
}

/// One file can be read from anywhere too, and what's given is held to what
/// was said of it.
#[test]
fn what_a_program_gives_is_what_it_said() {
    let missing = Cell::new(None);
    let file = |length: &str, give: &str| {
        let made = made(ABOUT, &format!(r#"(func (export "open") (result i32) i32.const 2) (func (export "length") (result i64) {length})
            (func (export "give") (param $at i64) (param $len i32) (result i64) {give})"#)).expect("program");
        let Ok(Some(Opened::File(_, way))) = made.open(&Held(b"bytes", &missing)) else { panic!("no file") };
        let contents = Contents { src: Box::new(Held(b"bytes", &missing)), of: Asked::file(&made, way), reading: Arc::default() };
        let mut out = Vec::new();
        contents.write_to(&mut out).map(|()| out).map_err(|e| e.to_string())
    };
    let one = "(drop (call $read (local.get $at) (i32.const 8) (i32.const 1))) i64.const 0x800000001";
    assert_eq!(file("i64.const 5", one), Ok(b"bytes".to_vec()), "a byte at a time");
    for (length, give, why) in [
        ("i64.const 5", "i64.const 0", "gives 0 bytes where it has 5"),
        ("i64.const 5", "i64.const 6", "gives 6 bytes where it has 5"),
        ("i64.const 5", "i64.const 0xffffffff00000001", "memory it hasn't got"),
        ("i64.const 5", "(loop $on (br $on)) unreachable", "too long"),
    ] {
        let said = file(length, give).expect_err(give);
        assert!(said.contains(why), "{give}: {said}");
    }

    // A tree's one entry, at 100 in memory: a file of two bytes, at 0
    let tree = |entry: &[u8], rest: &str| {
        let entry = entry.iter().fold(String::new(), |all, byte| format!("{all}\\{byte:02x}"));
        made(&ABOUT.replace("file", "tree"), &format!(r#"{OPENS} (global $n (mut i32) (i32.const 0)) (data (i32.const 100) "{entry}") (func (export "pick") (param i64))
            (func (export "list") (result i64) (global.set $n (i32.add (global.get $n) (i32.const 1)))
                (select (i64.const {}) (i64.const 0) (i32.eq (global.get $n) (i32.const 1)))) {rest}"#, (100_u64 << 32) + 37)).expect("program")
    };
    let entry = |what: u8, way: u8| [&[what, way, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..], &[0; 8], &2_u64.to_le_bytes(), &[0; 8], &1_u32.to_le_bytes(), b"a"].concat();
    let lists = |entry: &[u8]| tree_of(&tree(entry, ""), b"");
    assert!(lists(&entry(b'f', 1)).expect("list").expect("a tree").at(b"a").is_some());
    for wrong in [entry(b'x', 1), entry(b'f', 0), entry(b'f', 3), [&entry(b'f', 1)[..32], &[2, 0, 0, 0, b'a']].concat()] {
        assert!(lists(&wrong).expect_err("no entry").to_string().contains("lists what can't be read"), "{wrong:?}");
    }
    let gives = |pieces: u32| {
        let next = format!(r#"(global $m (mut i32) (i32.const 0)) (func (export "next") (result i64) (global.set $m (i32.add (global.get $m) (i32.const 1)))
            (select (i64.const 1) (i64.const 0) (i32.le_u (global.get $m) (i32.const {pieces}))))"#);
        let tree = tree_of(&tree(&entry(b'f', 1), &next), b"").expect("list").expect("a tree");
        let Some(Found::File(member)) = tree.at(b"a") else { panic!("no file") };
        let contents = member.open(Box::new(Held(b"", &missing)), Arc::default());
        contents.read_at(0, 2).map_err(|e| e.to_string())
    };
    assert_eq!(gives(2), Ok(vec![0, 0]));
    for pieces in [1, 3] {
        assert!(gives(pieces).expect_err("another size").contains("another size"), "{pieces}");
    }
}

/// The views of `views/`, and what the `xz` and `zstd` commands made of
/// `words(100_000)`: in one block, in blocks of 30,000 (with a filter for
/// x86 and SHA-256), and given a file and a pipe.
const XZ: &[u8] = include_bytes!("../../../views/xz.wasm");
const ZSTD: &[u8] = include_bytes!("../../../views/zstd.wasm");
const ONE_XZ: &[u8] = include_bytes!("../../../tests/fixtures/packed/one.xz");
const BLOCKS_XZ: &[u8] = include_bytes!("../../../tests/fixtures/packed/blocks.xz");
const SIZED_ZST: &[u8] = include_bytes!("../../../tests/fixtures/packed/sized.zst");
const PIPED_ZST: &[u8] = include_bytes!("../../../tests/fixtures/packed/piped.zst");

/// A frame of zstd's that's to be skipped.
fn skipped(magic: u32, holds: &[u8]) -> Vec<u8> {
    [&magic.to_le_bytes(), &u32::try_from(holds.len()).expect("small").to_le_bytes(), holds].concat()
}

/// These frames, each of `words(100_000)`, and a table of them.
fn seekable(frames: &[&[u8]]) -> Vec<u8> {
    let mut table: Vec<u8> = frames.iter().flat_map(|frame| [u32::try_from(frame.len()).expect("small"), 100_000]).flat_map(u32::to_le_bytes).collect();
    table.extend(u32::try_from(frames.len()).expect("few").to_le_bytes());
    table.extend([0, 0xb1, 0xea, 0x92, 0x8f]);
    [frames.concat(), skipped(0x184d_2a5e, &table)].concat()
}

/// What one file a program gives is, read how it says.
fn one_file<'a>(program: &Arc<Program>, src: Counted<'a>) -> io::Result<Option<Contents<'a>>> {
    Ok(match program.open(&src)? {
        Some(Opened::File(_, way)) => Some(Contents { src: Box::new(src), of: Asked::file(program, way), reading: Arc::default() }),
        _ => None,
    })
}

/// What the commands packed is what was packed, of however many streams,
/// blocks and frames, and is as long as it says without being unpacked.
#[test]
fn xz_and_zstd_are_one_file_read_from_anywhere() {
    let (xz, zstd) = (program(XZ).expect("xz"), program(ZSTD).expect("zstd"));
    let words = words(100_000);
    let (missing, reads) = (Cell::new(None), Cell::new(0));
    let table = seekable(&[PIPED_ZST, SIZED_ZST, PIPED_ZST]);
    for (what, program, src, times, way, says) in [
        ("a block", &xz, ONE_XZ.to_vec(), 1, Way::InOrder, true),
        ("blocks", &xz, BLOCKS_XZ.to_vec(), 1, Way::Anywhere, true),
        ("streams", &xz, [ONE_XZ, &[0; 8], BLOCKS_XZ, ONE_XZ, &[0; 4]].concat(), 3, Way::Anywhere, true),
        ("a frame", &zstd, SIZED_ZST.to_vec(), 1, Way::InOrder, true),
        ("a frame from a pipe", &zstd, PIPED_ZST.to_vec(), 1, Way::InOrder, false),
        ("frames", &zstd, [&skipped(0x184d_2a50, b"1234")[..], SIZED_ZST, SIZED_ZST].concat(), 2, Way::InOrder, true),
        ("frames with a table", &zstd, table, 3, Way::Anywhere, true),
    ] {
        let data = words.repeat(times);
        let file = one_file(program, Counted(Held(&src, &missing), &reads)).expect("open").expect(what);
        assert_eq!(file.of.way, way, "{what}");
        assert_eq!(file.size().expect("size"), len64(&data), "{what}");
        if way == Way::InOrder {
            assert_eq!(file.reading.says.get().copied().flatten().is_some(), says, "{what}");
            assert_eq!(file.reading.ran.held() == 0, says, "{what}, unpacked only if it doesn't say");
        }
        for at in [data.len() - 10, 0, 59_990, 100, data.len() / 2, 29_999] {
            let read = file.read_at(u64::try_from(at).expect("small"), 40_000).expect(what);
            assert!(read == data[at..data.len().min(at.saturating_add(40_000))], "{what} from {at}");
        }
        let mut all = Vec::new();
        file.write_to(&mut all).expect(what);
        assert!(all == data, "{what}");
    }
    // Only the last block, its index and what's read ahead
    let long = [ONE_XZ; 20].concat();
    let file = one_file(&xz, Counted(Held(&long, &missing), &reads)).expect("open").expect("xz");
    reads.set(0);
    assert_eq!(file.read_at(1_950_000, 10).expect("read"), words[50_000..50_010]);
    assert!(reads.get() < 3 * ONE_XZ.len(), "{} read", reads.get());
}

/// Cut short, or with a byte changed, it's an error, unless the byte
/// counts for nothing: never other contents.
#[test]
fn xz_and_zstd_that_s_damaged_is_an_error() {
    let missing = Cell::new(None);
    let data = words(100_000);
    let twice = data.repeat(2);
    let table = seekable(&[SIZED_ZST, PIPED_ZST]);
    for (program, src, data) in [(XZ, ONE_XZ, &data), (XZ, BLOCKS_XZ, &data), (ZSTD, SIZED_ZST, &data), (ZSTD, PIPED_ZST, &data), (ZSTD, &table, &twice)] {
        let program = program_of(program);
        let read = |src: &[u8]| {
            let reads = Cell::new(0);
            let file = one_file(&program, Counted(Held(src, &missing), &reads))?.ok_or(io::ErrorKind::InvalidData)?;
            let mut out = Vec::new();
            file.size()?;
            file.write_to(&mut out).map(|()| out)
        };
        assert_eq!(read(src).expect("whole"), *data);
        assert!(read(&src[..src.len() / 3]).is_err());
        let ends = src.len() - 40;
        for at in (0..40).chain((40..ends).step_by(4_999)).chain(ends..src.len()) {
            let mut changed = src.to_vec();
            changed[at] ^= 0x41;
            // All but the table of some frames is all that's in them
            for (what, src) in [("cut", &src[..at]), ("changed", &changed)] {
                assert!(read(src).map_or(true, |read| read == *data), "{what} at {at} of {}", changed.len());
            }
        }
    }
    for program in [XZ, ZSTD].map(program_of) {
        for not in [&b""[..], b"words", b"\xfd7zXZ", b"\x28\xb5\x2f", &skipped(0x184d_2a50, b"")] {
            assert!(program.open(&Held(not, &missing)).expect("open").is_none());
        }
    }
}

fn program_of(bytes: &[u8]) -> Arc<Program> { program(bytes).expect("program") }

/// All of the above again, compiled, and what only that does.
#[cfg(feature = "compile")]
mod compiled {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::testutil::Scratch;

    /// The same test, of programs compiled first.
    macro_rules! compiled {
        ($($test:ident)*) => { $(
            #[test]
            fn $test() {
                COMPILED.set(true);
                super::$test();
            }
        )* };
    }

    compiled! {
        bzip2_is_one_file_of_all_its_runs_read_from_anywhere
        bzip2_cut_short_or_changed_is_an_error
        a_program_that_s_wrong_is_stopped
        a_program_is_gone_back_to_only_if_it_says_so
        a_zip_is_the_same_by_a_program_as_by_hk
        a_zip_with_long_records_is_the_same_by_both
        a_file_read_from_anywhere_reads_only_what_s_asked_for
        what_a_program_gives_is_what_it_said
        xz_and_zstd_are_one_file_read_from_anywhere
        xz_and_zstd_that_s_damaged_is_an_error
    }

    #[test]
    fn one_begun_interpreted_goes_on_compiled() {
        let data = words(3 << 20);
        let packed = bzip2(&data);
        let program = program(BZ2).expect("program");
        let missing = Cell::new(None);
        let bz2 = contents(&program, &packed, &missing);
        let half = data.len() / 2;
        let same = bz2.read_at(0, half).expect("the first half") == data[..half];
        assert!(same, "the first half");
        program.compiled.compile();
        assert!(program.compiled.machine(0).is_some(), "compiled");
        let same = bz2.read_at(len64(&data[..half]), data.len()).expect("the rest") == data[half..];
        assert!(same, "the rest");
    }

    #[test]
    fn one_s_compiled_in_the_background_only_if_there_s_somewhere_to_keep_it() {
        let scratch = Scratch::new("compiled-loaded");
        let kept = Program::load(crate::claim::tag("a view").expect("cid"), BZ2, Some(&scratch.0)).expect("program");
        kept.compiled.wait();
        assert!(kept.compiled.machine(0).is_some(), "compiled");
        let data = words(9 << 20);
        let packed = bzip2(&data);
        let program = program(BZ2).expect("program");
        let missing = Cell::new(None);
        let same = contents(&program, &packed, &missing).read_at(0, data.len()).expect("read") == data;
        assert!(same, "read");
        assert!(program.compiled.machine(0).is_none(), "nowhere to keep it");
    }

    #[test]
    fn what_s_compiled_is_kept_and_only_loaded_if_it_s_whole_and_ours() {
        let scratch = Scratch::new("compiled-kept");
        let dir = scratch.0.join("views");
        let load = || Program::load(crate::claim::tag("a view").expect("cid"), BZ2, Some(&dir)).expect("program");
        // Whether it was loaded, once what's begun is done
        let ready = || {
            let program = load();
            program.compiled.wait();
            program.compiled.loaded()
        };
        assert!(!ready(), "nothing's kept yet");
        assert!(ready(), "loaded");
        assert_eq!(fs::metadata(&dir).expect("there").permissions().mode() & 0o777, 0o700);

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).expect("set");
        assert!(!ready(), "others could have written it");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("set");
        assert!(ready(), "ours again");

        let kept: Vec<_> = fs::read_dir(&dir).expect("list").map(|entry| entry.expect("entry").path()).collect();
        let [kept] = kept.as_slice() else { panic!("{kept:?}") };
        let mut code = fs::read(kept).expect("read");
        let middle = code.len() / 2;
        code[middle] ^= 1;
        fs::write(kept, &code).expect("write");
        assert!(!ready(), "changed");
        assert!(ready(), "kept anew");
    }
}
