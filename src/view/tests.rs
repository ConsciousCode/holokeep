use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;
use crate::block::Block;
use crate::cid::{Cidv1Spec, DAG_CBOR_CODEC, GIT_RAW_CODEC};
use crate::dag::{BalancedLayout, DynamicDirectory};
use crate::hamt::Hamt;
use crate::import::Importer;
use crate::multihash::MultihashFunc;
use crate::store::{Catalog, Db};
use crate::testutil::Scratch;

/// A catalog, and what's been had of it; and what's as good as elsewhere,
/// and can't be had.
struct Counting {
    catalog: Catalog,
    had: RefCell<Vec<Link>>,
    away: RefCell<Vec<Link>>,
}

impl Counting {
    fn new() -> Self {
        Self { catalog: Catalog::standard(Db::memory().expect("db")).expect("catalog"), had: RefCell::default(), away: RefCell::default() }
    }

    fn put(&self, codec: u64, data: &[u8]) -> Link {
        let block: Block = Block::hash(Cidv1Spec::new(codec, MultihashFunc::Sha2_256), data.into());
        self.catalog.put_block(&block, crate::cid::CidVersion::V1).expect("put");
        block.cid().clone().into()
    }
}

impl Fetch for Counting {
    fn fetch(&self, cid: &Link) -> io::Result<Vec<u8>> {
        self.had.borrow_mut().push(cid.clone());
        if self.away.borrow().contains(cid) {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.catalog.fetch(cid)
    }
}

/// A directory of `big`, and `many`, a HAMT of a hundred files in shards of
/// eight.
fn soup() -> (Counting, Link, Vec<u8>) {
    let scratch = Scratch::new("view");
    let many = scratch.path().join("t/many");
    std::fs::create_dir_all(&many).expect("mkdir");
    let big: Vec<u8> = (0..20_000u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
    std::fs::write(scratch.path().join("t/big"), &big).expect("write");
    for i in 0..100 {
        std::fs::write(many.join(format!("entry-{i}")), i.to_string()).expect("write");
    }
    let mut src = Counting::new();
    let importer = Importer {
        chunk_size: 64,
        layout: BalancedLayout { width: 3 },
        directory: DynamicDirectory { threshold: 400, hamt: Hamt { fanout: 8 } },
        ..Importer::default()
    };
    let root = importer.add_path(&scratch.path().join("t"), &mut src.catalog, &mut |_, _| {}).expect("import").expect("root").cid;
    (src, root.into(), big)
}

fn bytes(node: Node<'_>) -> Vec<u8> {
    let Node::Bytes(bytes) = node else { panic!("not bytes") };
    let mut out = Vec::new();
    bytes.write_to(&mut out).expect("write");
    assert_eq!(bytes.size().expect("size"), crate::dag::len64(&out));
    out
}

/// A lens that keeps nothing between reads, so pieces are all it has.
struct Plain(Vec<u8>);

impl Bytes for Plain {
    fn size(&self) -> io::Result<u64> { Ok(crate::dag::len64(&self.0)) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let start = usize::try_from(offset).expect("offset").min(self.0.len());
        Ok(self.0[start..start.saturating_add(size).min(self.0.len())].to_vec())
    }
}

#[test]
fn what_s_written_a_piece_at_a_time_is_all_of_it() {
    for size in [0, 1, PIECE, PIECE + 1, 2 * PIECE] {
        let data: Vec<u8> = (0..size).map(|i| u8::try_from(i % 251).expect("byte")).collect();
        let same = bytes(Node::Bytes(Box::new(Plain(data.clone())))) == data;
        assert!(same, "{size}");
    }
}

/// Through `unixfs`, a file is its bytes and a directory its names; and by
/// its codec alone, each is a dag-pb node.
#[test]
fn a_block_is_what_its_lens_makes_of_it() {
    let (src, root, big) = soup();
    let Node::Map(map) = Lens::Unixfs.read(&src, &root).expect("read") else { panic!("not a map") };
    let names: Vec<Vec<u8>> = map.entries().expect("entries").into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, [b"big".to_vec(), b"many".to_vec()]);
    assert!(map.get(b"none").expect("get").is_none());
    assert_eq!(bytes(Lens::Unixfs.walk(&src, &root, b"big").expect("walk")), big);

    let Node::Value(Ipld::Map(node)) = Lens::Data.read(&src, &root).expect("read") else { panic!("not a map") };
    assert_eq!(node.keys().collect::<Vec<_>>(), ["Data", "Links"]);
    let Node::Value(name) = Lens::Data.walk(&src, &root, b"/Links/1/Name").expect("walk") else { panic!("not a value") };
    assert_eq!(name, Ipld::String("many".to_owned()));
    // A link on the way is followed, and one at the end
    for path in [&b"Links/0/Hash"[..], b"Links/0/Hash/"] {
        assert!(matches!(Lens::Data.walk(&src, &root, path), Ok(Node::Value(Ipld::Map(_)))));
    }
}

/// One name in a sharded directory takes the shards on its way, and part
/// of a file the blocks it's in.
#[test]
fn only_what_s_asked_for_is_fetched() {
    let (src, root, big) = soup();
    let many = match Lens::Data.walk(&src, &root, b"Links/1").expect("walk") {
        Node::Value(Ipld::Map(link)) => link.get("Hash").cloned(),
        _ => None,
    };
    let Some(Ipld::Link(many)) = many else { panic!("not a link") };
    src.had.take();
    let Node::Map(map) = Lens::Unixfs.read(&src, &many).expect("read") else { panic!("not a map") };
    let all: BTreeMap<Vec<u8>, Ipld> = map.entries().expect("entries").into_iter().collect();
    let shards = src.had.take().len();
    assert_eq!(all.len(), 100);
    assert!(shards > 12, "{shards}");
    for (name, value) in &all {
        assert_eq!(map.get(name).expect("get").as_ref(), Some(value), "{name:?}");
        let had = src.had.take().len();
        assert!(had <= 5, "{had} of {shards} shards had for {name:?}");
    }
    assert!(map.get(b"entry-100").expect("get").is_none());

    let Node::Bytes(file) = Lens::Unixfs.walk(&src, &root, b"big").expect("walk") else { panic!("not bytes") };
    src.had.take();
    assert_eq!(file.read_at(10_000, 100).expect("read"), big[10_000..10_100]);
    let had = src.had.take().len();
    assert!(had < 15, "{had} blocks had for 100 bytes");
}

/// A read that failed for what wasn't here is made again once it is.
#[test]
fn a_read_that_stopped_at_a_missing_block_is_made_again() {
    let (src, root, big) = soup();
    let node = Lens::Unixfs.walk(&src, &root, b"big").expect("walk");
    let Node::Bytes(file) = node else { panic!("not bytes") };
    src.had.take();
    file.read_at(10_000, 10).expect("read");
    let leaf = src.had.take().pop().expect("a leaf");
    src.away.borrow_mut().push(leaf);
    assert_eq!(file.read_at(10_000, 10).expect_err("away").kind(), io::ErrorKind::NotFound);
    assert!(file.read_at(0, 10).is_ok(), "the rest is still there");
    src.away.take();
    assert_eq!(file.read_at(10_000, 10).expect("read"), big[10_000..10_010]);
}

/// What UnixFS says nothing of is read by its codec on the way through.
#[test]
fn a_path_goes_on_through_what_the_lens_has_no_reading_of() {
    let (src, root, _) = soup();
    let cbor = |value: &Ipld| crate::dagcbor::to_vec(value).expect("cbor");
    let inner = src.put(DAG_CBOR_CODEC, &cbor(&Ipld::List(vec![Ipld::Null, Ipld::Link(root)])));
    let outer = src.put(DAG_CBOR_CODEC, &cbor(&Ipld::Map([("in".to_owned(), Ipld::Link(inner))].into())));
    assert_eq!(bytes(Lens::Unixfs.walk(&src, &outer, b"in/1/many/entry-7").expect("walk")), b"7");
    for path in [&b"in/2"[..], b"in/x", b"out", b"in/0/a", b"in/1/big/a", b"in/1/many/\xff"] {
        assert_eq!(Lens::Unixfs.walk(&src, &outer, path).err().expect("nothing there").kind(), io::ErrorKind::NotFound, "{path:?}");
    }
    let git = src.put(GIT_RAW_CODEC, b"blob 0\0");
    assert_eq!(Lens::Data.read(&src, &git).err().expect("no model").kind(), io::ErrorKind::InvalidData);
}
