use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io;
use std::sync::Arc;

use crate::block::Block;
use crate::dag::BlockSink;
use crate::import::{Cut, Importer};
use crate::testutil::Scratch;
use crate::view::tar::tests::tar;
use crate::view::zip::tests::zipped;
use super::super::Program;

/// The chunkers built in `chunkers/`.
const TAR: &[u8] = include_bytes!("../../../../chunkers/tar.wasm");
const ZIP: &[u8] = include_bytes!("../../../../chunkers/zip.wasm");
const FASTCDC: &[u8] = include_bytes!("../../../../chunkers/fastcdc.wasm");

/// The CIDs of the blocks put.
#[derive(Debug, Default)]
struct Blocks(BTreeSet<String>);

impl BlockSink for Blocks {
    fn put(&mut self, block: Block) -> io::Result<()> {
        self.0.insert(block.cid().to_string());
        Ok(())
    }
}

impl Blocks {
    /// Those of leaves alone, which are raw.
    fn leaves(&self) -> BTreeSet<&String> { self.0.iter().filter(|cid| cid.starts_with("bafkrei")).collect() }

    fn shared(&self, other: &Self) -> usize { self.leaves().intersection(&other.leaves()).count() }
}

/// Bytes, as a view's given them.
struct Plain(&'static [u8]);

impl crate::view::Bytes for Plain {
    fn size(&self) -> io::Result<u64> { Ok(crate::dag::len64(self.0)) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let from = self.0.get(usize::try_from(offset).expect("small")..).unwrap_or_default();
        Ok(from.get(..size.min(from.len())).unwrap_or_default().to_vec())
    }
}

fn program(bytes: &[u8]) -> Arc<Program> {
    Arc::new(Program::load(crate::claim::tag("a chunker").expect("cid"), bytes, None).expect("program"))
}

fn cutting(bytes: &[u8]) -> Importer { Importer { cut: Some(Cut::new(program(bytes))), ..Importer::default() } }

/// A file of these bytes imported: its root, and its blocks.
fn imported(importer: &Importer, data: &[u8]) -> io::Result<(String, Blocks)> {
    let scratch = Scratch::new("cut");
    let path = scratch.path().join("file");
    std::fs::write(&path, data)?;
    let mut blocks = Blocks::default();
    let root = importer.add_path(&path, &mut blocks, &mut |_, _| {})?.expect("a file");
    Ok((root.cid.to_string(), blocks))
}

fn alone(data: &[u8]) -> Blocks { imported(&Importer::default(), data).expect("import").1 }

/// Bytes that pack to nothing, each run of them different.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len).map(|_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()[0]
    }).collect()
}

#[test]
fn a_tar_cut_where_its_files_are_has_their_leaves() {
    let (big, mid, small) = (noise(2_500_000, 1), noise(40_000, 2), noise(100, 3));
    let tarred = tar(&[("d/big", b'0', &big, ""), ("d/mid", b'0', &mid, ""), ("d/small", b'0', &small, "")]);
    let importer = cutting(TAR);
    let (root, blocks) = imported(&importer, &tarred).expect("import");
    let big = alone(&big);
    assert_eq!(blocks.shared(&big), 3, "each of the big file's leaves");
    assert_eq!(blocks.shared(&alone(&mid)), 1, "the middling file, whole");
    assert_eq!(blocks.shared(&alone(&small)), 0, "one too small to be worth a block of its own");
    assert_eq!(importer.cut.as_ref().expect("cut").taken().iter().map(ToString::to_string).collect::<Vec<_>>(), [root]);
    // By size alone, a tar has none of them
    assert_eq!(imported(&Importer::default(), &tarred).expect("import").1.shared(&big), 0);
}

#[test]
fn a_zip_cut_where_its_files_are_shares_them_packed_or_not() {
    let (big, other) = (noise(2_500_000, 4), noise(50_000, 5));
    for long in [false, true] {
        let stored = imported(&cutting(ZIP), &zipped(&[("big", &big, 0, 0o644)], long)).expect("import").1;
        assert_eq!(stored.shared(&alone(&big)), 3, "stored, it's the file's leaves, zip64 {long}");
        // Packed, the same file packed the same way in another zip
        let one = imported(&cutting(ZIP), &zipped(&[("big", &big, 8, 0o644), ("other", &other, 0, 0o644)], long)).expect("import").1;
        let two = imported(&cutting(ZIP), &zipped(&[("first", b"something else", 0, 0o644), ("big", &big, 8, 0o644)], long)).expect("import").1;
        assert!(one.shared(&two) >= 3, "packed, the zips share it, zip64 {long}");
    }
}

#[test]
fn fastcdc_moves_only_the_cuts_near_a_change() {
    let before = noise(4_000_000, 6);
    let after = [&before[..1_500_000], b"a few bytes", &before[1_500_000..]].concat();
    let ((_, was), (_, is)) = (imported(&cutting(FASTCDC), &before).expect("import"), imported(&cutting(FASTCDC), &after).expect("import"));
    assert!(was.leaves().len() >= 8, "leaves of some 256 KiB");
    assert!(was.leaves().len() - was.shared(&is) <= 2, "{} of {} leaves are another", was.leaves().len() - was.shared(&is), was.leaves().len());
    assert_eq!(alone(&before).shared(&alone(&after)), 1, "cut by size, only those before the change are shared");
}

#[test]
fn what_a_chunker_doesnt_cut_is_cut_by_size() {
    let data = noise(1_500_000, 7);
    let importer = cutting(TAR);
    assert_eq!(imported(&importer, &data).expect("import").0, imported(&Importer::default(), &data).expect("import").0);
    assert!(importer.cut.as_ref().expect("cut").taken().is_empty(), "it's not said to have cut what it didn't");
}

/// A chunker that says it cuts every file at these places, in turn.
fn cutting_at(places: &[u64], open: u32) -> Importer {
    let data = places.iter().chain([&u64::MAX]).flat_map(|at| at.to_le_bytes()).fold(String::new(), |mut data, byte| {
        let _ = write!(data, "\\{byte:02x}");
        data
    });
    let wat = format!(
        r#"(module (@custom "hk-view" "interface = 1\ngives = \"cuts\"")
            (memory (export "memory") 1)
            (data (i32.const 0) "{data}")
            (global $n (mut i32) (i32.const 0))
            (func (export "open") (result i32) i32.const {open})
            (func (export "next") (result i64)
                (global.set $n (i32.add (global.get $n) (i32.const 8)))
                (i64.load (i32.sub (global.get $n) (i32.const 8)))))"#
    );
    cutting(&wat::parse_str(wat).expect("wat"))
}

#[test]
fn a_chunker_s_cuts_are_in_order_and_within_the_file() {
    let data = noise(5000, 8);
    let (_, blocks) = imported(&cutting_at(&[10, 4000], 1), &data).expect("import");
    assert_eq!(blocks.leaves().len(), 3);
    for (wrong, why) in [(&[10, 10][..], "the same twice"), (&[10, 5], "backwards"), (&[5000], "at the end"), (&[9000], "past it")] {
        let failed = imported(&cutting_at(wrong, 1), &data).expect_err(why).to_string();
        assert!(failed.contains("isn't after"), "{why}: {failed}");
    }
    assert!(imported(&cutting_at(&[], 2), &data).is_err(), "`open` saying what isn't known");
}

#[test]
fn a_chunker_is_no_view_and_a_view_no_chunker() {
    let chunker = program(TAR);
    let src = Plain(b"anything");
    assert!(chunker.open(&src).is_err());
    assert!(program(super::super::tests::BZ2).cut(&src).is_err());
}
