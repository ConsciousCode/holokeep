use super::*;
use crate::cid::{AnyCid, Cidv1Spec, DAG_CBOR_CODEC, DAG_PB_CODEC, RAW_CODEC};
use crate::dag::{BalancedLayout, DynamicDirectory};
use crate::hamt::Hamt;
use crate::import::Importer;
use crate::multihash::MultihashFunc;
use crate::dag::Provenance;
use crate::testutil::Scratch;
use crate::unixfs;

mod converge;
mod room;

fn router() -> Catalog {
    Catalog::standard(Db::memory().expect("db")).expect("router")
}

/// How many blocks are in each form, whichever volume.
fn forms(router: &Catalog) -> Vec<(String, u64)> {
    let mut forms = std::collections::BTreeMap::new();
    for (_, form, n) in router.stats().expect("stats") {
        let total: &mut u64 = forms.entry(form).or_default();
        *total = total.saturating_add(n);
    }
    forms.into_iter().collect()
}

fn raw(data: &[u8]) -> Block {
    Block::hash(Cidv1Spec::default(), data.into())
}

fn block(codec: u64, data: &[u8]) -> Block {
    Block::hash(Cidv1Spec::new(codec, MultihashFunc::Sha2_256), data.into())
}

/// Put blocks into a router while keeping a copy of each.
struct Tee<'a> {
    router: &'a mut Catalog,
    blocks: Vec<Block>,
}

impl BlockSink for Tee<'_> {
    fn put(&mut self, block: Block) -> io::Result<()> {
        self.blocks.push(block.clone());
        BlockSink::put(self.router, block)
    }
}

/// Import a tree with every kind of UnixFS node: chunked files at several
/// depths, a basic and a HAMT directory, a symlink and an empty file.
fn import_everything(router: &mut Catalog) -> Vec<Block> {
    let scratch = Scratch::new("store-import");
    let t = scratch.path().join("t");
    let shard = t.join("shard");
    std::fs::create_dir_all(&shard).expect("mkdir");
    std::fs::write(t.join("small"), "hello world").expect("write");
    std::fs::write(t.join("big"), (0..5000u32).map(|i| i.to_le_bytes()[0]).collect::<Vec<_>>()).expect("write");
    std::fs::write(t.join("empty"), "").expect("write");
    std::os::unix::fs::symlink("small", t.join("link")).expect("symlink");
    for c in 'a'..='z' {
        std::fs::write(shard.join(c.to_string()), c.to_string()).expect("write");
    }
    // Small chunks and fanouts so a little data makes deep trees and nested shards
    let importer = Importer {
        chunk_size: 64,
        layout: BalancedLayout { width: 3 },
        directory: DynamicDirectory { threshold: 400, hamt: Hamt { fanout: 8 } },
        ..Importer::default()
    };
    let mut tee = Tee { router, blocks: Vec::new() };
    importer.add_path(&t, &mut tee, &mut |_, _| {}).expect("import").expect("root");
    tee.blocks
}

#[test]
fn lists_directory_entries_sharded_or_not() {
    let mut router = router();
    import_everything(&mut router);
    let conn = router.db.conn();
    let names = |dir: i64| -> Vec<String> {
        conn.prepare("SELECT name FROM unixfs_entries WHERE directory = ?1 ORDER BY name").expect("prepare")
            .query_map([dir], |r| r.get::<_, Vec<u8>>(0)).expect("query")
            .map(|name| String::from_utf8(name.expect("row")).expect("utf-8"))
            .collect()
    };
    let entries_named = |name: &str| -> Vec<(i64, i64)> {
        conn.prepare("SELECT directory, target FROM unixfs_entries WHERE name = ?1").expect("prepare")
            .query_map([name.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?))).expect("query")
            .collect::<rusqlite::Result<_>>().expect("rows")
    };

    let [(top, shard)] = entries_named("shard")[..] else { panic!("one entry named shard") };
    assert_eq!(names(top), ["big", "empty", "link", "shard", "small"]);
    // The HAMT's entries, through its sub-shards, with their buckets split off
    assert_eq!(names(shard), ('a'..='z').map(String::from).collect::<Vec<_>>());
    let subshards: i64 = conn
        .query_row("SELECT count(*) FROM unixfs_links WHERE bucket IS NOT NULL AND name = x''", [], |r| r.get(0))
        .expect("count");
    assert!(subshards > 0, "no nested shards to descend through");
    // So finding an entry by name is the same either way
    assert_eq!(entries_named("q").iter().map(|&(dir, _)| dir).collect::<Vec<_>>(), [shard]);
    assert_eq!(entries_named("small").iter().map(|&(dir, _)| dir).collect::<Vec<_>>(), [top]);
}

#[test]
fn hamt_names_must_be_canonical_to_split() {
    use crate::pb::{PbLink, PbNode};
    let target = raw(b"hello").cid().to_bytes();
    let shard = |name: &[u8]| {
        let data = unixfs::DataBuf {
            data_type: unixfs::DataType::HAMTShard,
            data: Some(vec![0x01]),
            filesize: None,
            blocksizes: Vec::new(),
            hash_type: Some(0x22),
            fanout: Some(256),
            meta: unixfs::Meta::default(),
        }.encode();
        let node = PbNode { links: vec![PbLink { hash: target.as_slice().into(), name: Some(name), tsize: Some(5) }], data: Some(&data) };
        block(DAG_PB_CODEC, &node.encode())
    };
    let store = UnixfsStore::open(Db::memory().expect("db")).expect("store");
    assert_eq!(store.put(&shard(b"0Ahello")).expect("put"), Put::Stored);
    // Lowercase, too short, or not hex at all
    for name in [&b"0ahello"[..], b"A", b"ZZhello"] {
        assert_eq!(store.put(&shard(name)).expect("put"), Put::Declined, "{}", String::from_utf8_lossy(name));
    }
}

#[test]
fn sorts_blocks_by_structure() {
    let mut router = router();
    let blocks = import_everything(&mut router);
    assert!(blocks.len() > 50, "only {} blocks", blocks.len());

    for block in &blocks {
        let store = router.store_of(block.cid().multihash()).expect("index").expect("indexed");
        let expected = if block.cid().codec() == DAG_PB_CODEC { "unixfs" } else { "raw" };
        assert_eq!(store, expected, "{}", block.cid());

        // Rows or bytes, every block comes back exactly
        let cid = AnyCid::V1(block.cid().clone());
        assert_eq!(router.get_block(&cid).expect("get").as_ref(), Some(block));
    }
    let stats = forms(&router);
    assert!(stats.iter().any(|(store, n)| store == "unixfs" && *n > 10), "{stats:?}");
}

#[test]
fn raw_store() {
    let store = RawStore::open(Db::memory().expect("db")).expect("store");
    let block = raw(b"hello");
    let key = block.cid().multihash();
    assert!(!store.has(key).expect("has"));
    assert_eq!(store.get(key).expect("get"), None);

    assert_eq!(store.put(&block).expect("put"), Put::Stored);
    assert_eq!(store.put(&block).expect("put again"), Put::Stored);
    assert!(store.has(key).expect("has"));
    assert_eq!(store.get(key).expect("get").as_deref(), Some(&b"hello"[..]));
    assert_eq!(store.keys().expect("keys"), [Multihash::from(block.cid().clone())]);
}

#[test]
fn unixfs_store_declines_what_it_cant_manifest() {
    let store = UnixfsStore::open(Db::memory().expect("db")).expect("store");
    let file = raw(b"hello");
    let link = unixfs::Link { hash: file.cid(), name: b"hello", tsize: 5 };
    let canonical = unixfs::node_block(&[link], &unixfs::Data::directory());
    assert_eq!(store.put(&canonical).expect("put"), Put::Stored);
    // A file's mode and mtime are kept, and it's made again as it was
    let mut said = Vec::new();
    unixfs::Data::file(5, &[5]).with_meta(unixfs::Meta { mode: Some(0o755), mtime: Some((-1, 7)) }).encode(&mut said);
    let with_meta = block(DAG_PB_CODEC, &PbNode { links: vec![crate::pb::PbLink { hash: file.cid().to_bytes().into(), name: Some(b""), tsize: Some(5) }], data: Some(&said) }.encode());
    assert_eq!(store.put(&with_meta).expect("put"), Put::Stored);
    assert_eq!(store.get(with_meta.cid().multihash()).expect("get").as_deref(), Some(with_meta.data()));

    // The same node without a link name, as dag-pb allows
    let unnamed = PbNode {
        links: vec![crate::pb::PbLink { hash: file.cid().to_bytes().into(), name: None, tsize: Some(5) }],
        data: Some(b"\x08\x01"),
    };
    // With an mtime's nanoseconds said though they're none, which this
    // store doesn't keep
    let zero_nanos = PbNode { links: vec![], data: Some(ZERO_NANOS) };
    // Not UnixFS at all
    let not_unixfs = PbNode { links: vec![], data: Some(b"\xff") };
    for (label, bytes) in [
        ("unnamed link", unnamed.encode()),
        ("zero nanoseconds", zero_nanos.encode()),
        ("not UnixFS", not_unixfs.encode()),
        ("no data", PbNode::default().encode()),
    ] {
        assert_eq!(store.put(&block(DAG_PB_CODEC, &bytes)).expect("put"), Put::Declined, "{label}");
    }
    // Right bytes, wrong codec
    assert_eq!(store.put(&block(RAW_CODEC, canonical.data())).expect("put"), Put::Declined);
    assert_eq!(store.put(&block(DAG_CBOR_CODEC, b"\xa0")).expect("put"), Put::Declined);
    assert_eq!(store.keys().expect("keys").len(), 2);
}

use crate::pb::PbNode;

/// A file node whose mtime says nanoseconds though there are none: valid,
/// but not as UnixFS writes it, so the UnixFS store can't make it again.
const ZERO_NANOS: &[u8] = b"\x08\x02\x42\x07\x08\x01\x15\x00\x00\x00\x00";

#[test]
fn declined_blocks_fall_through() {
    let router = router();
    let odd = PbNode { links: vec![], data: Some(ZERO_NANOS) }.encode();
    let block = block(DAG_PB_CODEC, &odd);
    assert_eq!(router.put_block(&block, CidVersion::V1).expect("put"), "raw");
    let cid = AnyCid::V1(block.cid().clone());
    assert_eq!(router.get_block(&cid).expect("get").map(|b| b.into_data().into_vec()), Some(odd));
}

#[test]
fn unplaced_blocks_are_declined() {
    let db = Db::memory().expect("db");
    let unixfs_only: Vec<Box<dyn Store>> = vec![Box::new(UnixfsStore::open(db.clone()).expect("store"))];
    let router = Catalog::new(db, unixfs_only).expect("router");
    let block = raw(b"hello");
    assert!(matches!(router.put_block(&block, CidVersion::V1), Err(Error::Unplaced(_))));
    assert_eq!(BlockStore::put(&router, &block).expect("put"), Put::Declined);
    assert!(!router.has(block.cid().multihash()).expect("has"));
}

/// A router is itself a store, so routers nest.
struct Nested(Catalog);
impl Store for Nested {
    fn name(&self) -> &'static str { "nested" }
}
impl BlockIndex for Nested {
    fn has(&self, key: Key<'_>) -> Result<bool> { self.0.has(key) }
    fn keys(&self) -> Result<Vec<Multihash>> { self.0.keys() }
}
impl BlockSource for Nested {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> { self.0.get(key) }
}
impl BlockStore for Nested {
    fn put(&self, block: &Block) -> Result<Put> { BlockStore::put(&self.0, block) }
}

#[test]
fn routers_compose() {
    let inner = router();
    let db = Db::memory().expect("db");
    let outer = Catalog::new(db, vec![Box::new(Nested(inner))]).expect("router");
    let block = raw(b"hello");
    assert_eq!(outer.put_block(&block, CidVersion::V1).expect("put"), "nested");
    let cid = AnyCid::V1(block.cid().clone());
    assert_eq!(outer.get_block(&cid).expect("get"), Some(block));
}

#[test]
fn reindex_rebuilds_from_stores() {
    let mut router = router();
    let blocks = import_everything(&mut router);
    let before = router.stats().expect("stats");

    router.db.conn().execute("DELETE FROM blocks", []).expect("lose the index");
    let first = AnyCid::V1(blocks[0].cid().clone());
    assert_eq!(router.get_block(&first).expect("get"), None);

    let distinct: std::collections::HashSet<_> = blocks.iter().map(|b| b.cid().multihash().to_bytes()).collect();
    assert_eq!(router.reindex().expect("reindex"), distinct.len());
    assert_eq!(router.stats().expect("stats"), before);
    for block in &blocks {
        let cid = AnyCid::V1(block.cid().clone());
        assert_eq!(router.get_block(&cid).expect("get").as_ref(), Some(block));
    }
    // CID prefixes aren't derivable, so they must have survived
    let prefixes: i64 = router.db.conn().query_row("SELECT count(*) FROM block_cids", [], |r| r.get(0)).expect("count");
    assert_eq!(usize::try_from(prefixes).expect("count"), distinct.len());
}

#[test]
fn records_each_cid_prefix() {
    let router = router();
    let dir = unixfs::node_block(&[], &unixfs::Data::directory());
    router.put_block(&dir, CidVersion::V1).expect("put v1");
    router.put_block(&dir, CidVersion::V0).expect("put v0");
    router.put_block(&dir, CidVersion::V1).expect("put v1 again");
    let prefixes: Vec<Vec<u8>> = router.db.conn()
        .prepare("SELECT prefix FROM block_cids ORDER BY prefix").expect("prepare")
        .query_map([], |r| r.get(0)).expect("query")
        .collect::<rusqlite::Result<_>>().expect("rows");
    assert_eq!(prefixes, [vec![], vec![0x01, 0x70]]);
}

#[test]
fn detects_corruption() {
    let router = router();
    let block = raw(b"hello");
    router.put_block(&block, CidVersion::V1).expect("put");
    router.db.conn().execute("UPDATE raw_blocks SET data = x'00'", []).expect("corrupt");
    let cid = AnyCid::V1(block.cid().clone());
    assert!(matches!(router.get_block(&cid), Err(Error::Corrupt(_))));
}

#[test]
fn backrefs_come_from_link_rows() {
    let store = UnixfsStore::open(Db::memory().expect("db")).expect("store");
    let file = raw(b"hello");
    let link = unixfs::Link { hash: file.cid(), name: b"hello", tsize: 5 };
    let one = unixfs::node_block(std::slice::from_ref(&link), &unixfs::Data::directory());
    let two = unixfs::node_block(&[unixfs::Link { name: b"again", ..link.clone() }, link], &unixfs::Data::directory());
    store.put(&one).expect("put");
    store.put(&two).expect("put");

    let mut refs = store.backrefs(file.cid().multihash()).expect("backrefs");
    refs.sort_by_key(Multihash::to_bytes);
    let mut expected = vec![Multihash::from(one.cid().clone()), Multihash::from(two.cid().clone())];
    expected.sort_by_key(Multihash::to_bytes);
    assert_eq!(refs, expected);
    assert!(store.backrefs(one.cid().multihash()).expect("backrefs").is_empty());
}

#[test]
fn backrefs_span_cid_versions() {
    let store = UnixfsStore::open(Db::memory().expect("db")).expect("store");
    let child = unixfs::node_block(&[], &unixfs::Data::directory());
    let v0 = crate::cid::Cidv0::new(<[u8; 32]>::try_from(child.cid().digest_ref()).expect("sha2-256"));
    let entry = |hash: Vec<u8>| crate::pb::PbLink { hash: hash.into(), name: Some(b"child"), tsize: Some(4) };
    let by_v0 = PbNode { links: vec![entry(v0.to_bytes())], data: Some(b"\x08\x01") }.encode();
    let by_v1 = PbNode { links: vec![entry(child.cid().to_bytes())], data: Some(b"\x08\x01") }.encode();
    let (by_v0, by_v1) = (block(DAG_PB_CODEC, &by_v0), block(DAG_PB_CODEC, &by_v1));
    assert_eq!(store.put(&by_v0).expect("put"), Put::Stored);
    assert_eq!(store.put(&by_v1).expect("put"), Put::Stored);

    let mut refs = store.backrefs(child.cid().multihash()).expect("backrefs");
    refs.sort_by_key(Multihash::to_bytes);
    let mut expected = vec![Multihash::from(by_v0.cid().clone()), Multihash::from(by_v1.cid().clone())];
    expected.sort_by_key(Multihash::to_bytes);
    assert_eq!(refs, expected);
    // Each link still manifests with the CID it was written with
    assert_eq!(store.get(by_v0.cid().multihash()).expect("get").as_deref(), Some(by_v0.data()));
    assert_eq!(store.get(by_v1.cid().multihash()).expect("get").as_deref(), Some(by_v1.data()));
}

fn count(db: &Db, table: &str) -> usize {
    let n: i64 = db.conn().query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).expect("count");
    usize::try_from(n).expect("count")
}

#[test]
fn interns_each_multihash_once() {
    let mut router = router();
    let blocks = import_everything(&mut router);
    let distinct: std::collections::HashSet<_> = blocks.iter().map(|b| b.cid().multihash().to_bytes()).collect();
    // Every link target is a block of the import, so nothing else is known
    assert_eq!(count(&router.db, "multihashes"), distinct.len());
    assert_eq!(count(&router.db, "blocks"), distinct.len());
}

#[test]
fn links_to_absent_blocks_are_known() {
    let router = router();
    let absent = raw(b"never stored");
    let link = unixfs::Link { hash: absent.cid(), name: b"absent", tsize: 12 };
    let dir = unixfs::node_block(&[link], &unixfs::Data::directory());
    assert_eq!(router.put_block(&dir, CidVersion::V1).expect("put"), "unixfs");

    assert_eq!(count(&router.db, "multihashes"), 2);
    assert_eq!(count(&router.db, "blocks"), 1);
    assert!(router.db.lookup(absent.cid().multihash()).expect("lookup").is_some());
    assert!(!router.has(absent.cid().multihash()).expect("has"));
}

#[test]
fn referenced_multihashes_cant_be_deleted() {
    let router = router();
    let block = raw(b"hello");
    router.put_block(&block, CidVersion::V1).expect("put");
    assert!(router.db.conn().execute("DELETE FROM multihashes", []).is_err());
    // Once nothing refers to it, it can go, including the generation it
    // left in
    router.db.conn().execute_batch("DELETE FROM raw_blocks; DELETE FROM blocks; DELETE FROM block_cids;").expect("clear");
    assert!(router.db.conn().execute("DELETE FROM multihashes", []).is_err());
    router.db.conn().execute_batch("DELETE FROM generations;").expect("clear");
    assert_eq!(router.db.conn().execute("DELETE FROM multihashes", []).expect("delete"), 1);
}

#[test]
fn caps_digest_length() {
    let db = Db::memory().expect("db");
    let identity = |len: usize| Multihash::<Vec<u8>>::new(0x00, vec![7; len]);
    db.intern(identity(MAX_DIGEST_LEN).as_ref()).expect("128 bytes is fine");
    assert!(matches!(db.intern(identity(MAX_DIGEST_LEN + 1).as_ref()), Err(Error::Oversized(129))));

    // A node linking to an oversized identity CID isn't kept as rows
    let store = UnixfsStore::open(db).expect("store");
    let node = |len: usize| {
        let cid = Cidv1::new(RAW_CODEC, identity(len)).to_bytes();
        let link = crate::pb::PbLink { hash: cid.into(), name: Some(b"inline"), tsize: Some(1) };
        block(DAG_PB_CODEC, &PbNode { links: vec![link], data: Some(b"\x08\x01") }.encode())
    };
    assert_eq!(store.put(&node(MAX_DIGEST_LEN)).expect("put"), Put::Stored);
    assert_eq!(store.put(&node(MAX_DIGEST_LEN + 1)).expect("put"), Put::Declined);
}

#[test]
fn splits_cids() {
    let v1 = raw(b"hello");
    let bytes = v1.cid().to_bytes();
    let (prefix, key) = split_cid(&bytes).expect("v1");
    assert_eq!(prefix, [0x01, 0x55]);
    assert_eq!(key, v1.cid().multihash());

    let dir = unixfs::node_block(&[], &unixfs::Data::directory());
    let v0 = crate::cid::Cidv0::new(<[u8; 32]>::try_from(dir.cid().digest_ref()).expect("sha2-256")).to_bytes();
    let (prefix, key) = split_cid(&v0).expect("v0");
    assert!(prefix.is_empty());
    assert_eq!(key, dir.cid().multihash());

    for (label, bad) in [
        ("empty", vec![]),
        ("truncated", bytes[..bytes.len() - 1].to_vec()),
        ("trailing", [&bytes[..], b"\0"].concat()),
        ("non-minimal codec", [&[0x01, 0xd5, 0x00][..], &bytes[2..]].concat()),
        ("v0 that isn't sha2-256", [&[0x13, 0x20][..], &[0; 32]].concat()),
        ("version 2", [&[0x02][..], &bytes[1..]].concat()),
    ] {
        assert!(split_cid(&bad).is_none(), "{label}");
    }
}

/// What an anchor was stays referenced, and what's under it, till it's
/// forgotten; and forgetting never changes what it is.
#[test]
fn history_is_kept_till_its_forgotten() {
    let scratch = Scratch::new("history-kept");
    let catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let value = |data: &[u8]| -> (Block, Link) {
        let block = raw(data);
        catalog.put_block(&block, CidVersion::V1).expect("put");
        let cid = block.cid().clone().into();
        (block, cid)
    };
    let anchor = catalog.new_anchor().expect("anchor");
    catalog.keep(&anchor).expect("keep");
    let (old, older) = value(b"oldest");
    let (_, middle) = value(b"middle");
    let (_, now) = value(b"now");
    let first = catalog.set_anchor(&anchor, &older).expect("set");
    let second = catalog.set_anchor(&anchor, &middle).expect("set");
    let third = catalog.set_anchor(&anchor, &now).expect("set");
    assert!([&first, &second, &third].iter().all(|set| !set.to_bytes().is_empty()));
    assert!(catalog.referenced(old.cid().multihash()).expect("referenced"), "what it was");
    assert!(catalog.kept_under(old.cid().multihash()).expect("kept"));

    let everything = u64::MAX;
    let versions = catalog.versions_before(&anchor, everything).expect("versions");
    assert_eq!(versions.len(), 2, "all but what it is");
    assert_eq!(catalog.versions_before(&anchor, 0).expect("versions"), [], "nothing's before the start of time");
    catalog.forget_versions(&anchor, &versions).expect("forget").expect("a tomb");
    assert_eq!(catalog.anchor_value(&anchor).expect("value"), Some(now.clone()), "still what it is");
    assert_eq!(catalog.anchor_history(&anchor).expect("history").len(), 1);
    assert!(!catalog.referenced(old.cid().multihash()).expect("referenced"), "free to go");
    assert!(catalog.referenced(now.multihash()).expect("referenced"));
    assert_eq!(catalog.versions_before(&anchor, everything).expect("versions"), [], "nothing left to forget");
    assert_eq!(catalog.forget_versions(&anchor, &[]).expect("forget"), None);
}

/// Forgetting takes what's replaced too, whatever its clock said, or that
/// would be what the anchor is now.
#[test]
fn forgetting_a_version_takes_what_it_replaced() {
    let scratch = Scratch::new("history-skewed");
    let catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let anchor = catalog.new_anchor().expect("anchor");
    let at = |value: &Block, at: u64, prev: Vec<Link>| -> Link {
        catalog.put_block(value, CidVersion::V1).expect("put");
        let set = crate::claim::Set::new([anchor.clone()], value.cid().clone().into(), at).expect("set").after(Some(prev));
        catalog.put_claim(&Claim::Set(set)).expect("put")
    };
    // By its clock, the first's after the second, which replaced it
    let (first, second, third) = (raw(b"first"), raw(b"second"), raw(b"third"));
    let a = at(&first, 500, Vec::new());
    let b = at(&second, 100, vec![a]);
    at(&third, 900, vec![b]);
    let third_cid: Link = third.cid().clone().into();
    assert_eq!(catalog.anchor_value(&anchor).expect("value"), Some(third_cid.clone()));

    let versions = catalog.versions_before(&anchor, 200).expect("versions");
    assert_eq!(versions.len(), 2, "the second, and what it replaced, which it says is later");
    catalog.forget_versions(&anchor, &versions).expect("forget");
    assert_eq!(catalog.anchor_value(&anchor).expect("value"), Some(third_cid));
    assert_eq!(catalog.anchor_heads(&anchor).expect("heads").len(), 1);
}

/// Lost is only what's said of what isn't here: when it turns up, that's that.
#[test]
fn what_turns_up_is_not_lost() {
    let scratch = Scratch::new("lost");
    let repo = scratch.path().join("repo");
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    let gone = raw(b"gone");
    let cid: Link = gone.cid().clone().into();
    assert_eq!(catalog.lost_at(&cid).expect("lost"), None);

    let claim = catalog.report_lost(&cid).expect("report").expect("a claim");
    assert!(claim.hashcode() == IDENTITY, "small enough to dissolve");
    let at = catalog.lost_at(&cid).expect("lost").expect("it's lost");
    assert_eq!(catalog.lost_blocks().expect("list"), [(cid.clone(), at)]);
    assert_eq!(catalog.report_lost(&cid).expect("again"), None, "once is enough");
    // Read back from its rows, it's the same claim
    assert!(catalog.claims().expect("claims").dissolved().expect("dissolved").iter().any(|c| c.cid() == claim));

    catalog.put_block(&gone, CidVersion::V1).expect("put");
    assert_eq!(catalog.lost_at(&cid).expect("lost"), None, "it's here");
    assert!(catalog.lost_blocks().expect("list").is_empty());
    assert_eq!(catalog.report_lost(&cid).expect("report"), None, "what's here can't be lost");

    let other: Link = raw(b"other").cid().clone().into();
    catalog.report_lost(&other).expect("report").expect("a claim");
    assert_eq!(catalog.unreport_lost(&other).expect("unreport").len(), 1);
    assert_eq!(catalog.lost_at(&other).expect("lost"), None, "taken back");
}

/// A stranger can't talk a repo out of looking for something.
#[test]
fn only_those_who_count_can_say_a_block_is_lost() {
    let scratch = Scratch::new("lost-stranger");
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found");
    let cid: Link = raw(b"wanted").cid().clone().into();
    // Unsigned, as a stranger's would be
    let lost = Claim::Lost(crate::claim::Lost::new([cid.clone()], 5).expect("lost"));
    repo.put_block(&lost.block(), CidVersion::V1).expect("put");
    assert_eq!(repo.lost_at(&cid).expect("lost"), None);
    assert!(repo.lost_blocks().expect("list").is_empty());
    assert!(repo.worth_asking_for(&cid) && repo.worth_asking_for(&cid));
    // Its own key's does
    repo.report_lost(&cid).expect("report").expect("a claim");
    assert!(repo.lost_at(&cid).expect("lost").is_some());
}

/// Lost blocks are asked for now and then, not on every read.
#[test]
fn what_is_lost_is_not_asked_for_every_time() {
    let scratch = Scratch::new("lost-asked");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&asks);
    catalog.fetch_through(std::sync::Arc::new(move |_: &[Link]| {
        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        false
    }));
    let (lost, unknown): (Link, Link) = (raw(b"lost").cid().clone().into(), raw(b"unknown").cid().clone().into());
    catalog.report_lost(&lost).expect("report");
    for _ in 0..5 {
        assert!(!catalog.fetch_missing(std::slice::from_ref(&lost)));
    }
    assert_eq!(asks.load(std::sync::atomic::Ordering::Relaxed), 1, "once, then not for a while");
    for _ in 0..5 {
        catalog.fetch_missing(std::slice::from_ref(&unknown));
    }
    assert_eq!(asks.load(std::sync::atomic::Ordering::Relaxed), 6, "what isn't reported lost, every time");
}

/// A scan finds what was held, wasn't let go of, and something refers to.
#[test]
fn a_scan_finds_what_went_without_being_let_go() {
    let scratch = Scratch::new("lost-scan");
    let repo = scratch.path().join("repo");
    let t = scratch.path().join("t");
    std::fs::create_dir_all(&t).expect("mkdir");
    std::fs::write(t.join("file"), "imported in place").expect("write");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let (mount, root) = catalog.batch(|catalog| catalog.import_mounted(&Importer::default(), &t, &mut |_, _| {})).expect("import");
    assert!(catalog.lost_candidates().expect("scan").is_empty(), "nothing's gone");

    // Changed, what it was imported as is gone, though the anchor's value
    // still links to it
    std::fs::write(t.join("file"), "changed, as it may be").expect("write");
    let files = catalog.external_files(None).expect("files");
    assert_eq!(catalog.forget_changed(&files).expect("forget").len(), 1);
    let leaf: Link = raw(b"imported in place").cid().clone().into();
    assert_eq!(catalog.lost_candidates().expect("scan"), std::slice::from_ref(&leaf));
    assert_eq!(catalog.missing_under(&root).expect("missing"), std::slice::from_ref(&leaf));
    assert_eq!(catalog.anchor_value(&mount.anchor).expect("value"), Some(root));

    catalog.report_lost(&leaf).expect("report").expect("a claim");
    assert!(catalog.lost_candidates().expect("scan").is_empty(), "reported once");

    // Nothing refers to what was only ever put on its own
    let scratch2 = Scratch::new("lost-scan-alone");
    let alone = Catalog::open_repo(&scratch2.path().join("repo")).expect("catalog");
    let block = raw(b"alone");
    alone.put_block(&block, CidVersion::V1).expect("put");
    alone.db.conn().execute("DELETE FROM blocks", []).expect("gone");
    assert!(alone.lost_candidates().expect("scan").is_empty(), "nothing refers to it");
}

/// A report that a block's lost links to it, even once it's taken back, but
/// keeps nothing: what was rightly let go of isn't looked for on its
/// account, reported again, nor listed as missed.
#[test]
fn a_report_of_a_lost_block_is_no_reason_to_miss_it() {
    let scratch = Scratch::new("lost-ghost");
    let catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let (block, kept) = (raw(b"let go of"), raw(b"kept"));
    let cids: Vec<Link> = [&block, &kept].iter().map(|block| block.cid().clone().into()).collect();
    let [cid, kept_cid] = cids.as_slice() else { panic!("two") };
    for block in [&block, &kept] {
        catalog.put_block(block, CidVersion::V1).expect("put");
    }
    catalog.keep(kept_cid).expect("keep");
    for cid in &cids {
        catalog.lose(cid.multihash()).expect("lose");
        catalog.report_lost(cid).expect("report").expect("a claim");
    }
    let (listed, unkept) = catalog.lost_and_kept().expect("list");
    assert_eq!((listed.iter().map(|(cid, _)| cid).collect::<Vec<_>>(), unkept), (vec![kept_cid], 1));

    for cid in &cids {
        assert_eq!(catalog.unreport_lost(cid).expect("unreport").len(), 1);
    }
    assert!(!catalog.backrefs(cid.multihash()).expect("backrefs").is_empty(), "its report still links to it");
    assert_eq!(catalog.lost_candidates().expect("scan"), std::slice::from_ref(kept_cid));
}

/// However claims arrive, what's authorized is what it'd be worked out afresh,
/// though it's only worked out when it might have changed: certificates and
/// revocations, before and after what signs them.
#[test]
fn whats_authorized_is_kept_up_however_claims_arrive() {
    let scratch = Scratch::new("claims-authorized");
    let here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let root = here.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let others: Vec<crate::keys::Key> = (0..3).map(|_| crate::keys::Key::generate().expect("key")).collect();
    for other in &others {
        here.certify(&root, &other.id()).expect("certify");
    }
    let revoked = crate::claim::Device::new([others[0].id()]).expect("device");
    let tomb = crate::claim::Claim::Tomb(crate::claim::Tomb::new([crate::claim::Claim::Device(revoked).cid()]).expect("tomb"));
    here.put_block(&tomb.block(), CidVersion::V1).expect("tomb");
    here.sign_with(&root, [tomb.cid()]).expect("sign");
    let claims = here.claims().expect("claims");
    assert!(!claims.authorized(&others[0].id()).expect("authorized"), "revoked");
    assert!(claims.authorized(&others[1].id()).expect("authorized"));

    let mut sections: Vec<Block> = Vec::new();
    for key in here.keys().expect("keys") {
        let cid = here.cid_of(key.as_ref()).expect("cid").expect("cid");
        sections.push(here.get_block(&cid).expect("get").expect("block"));
    }
    for claim in claims.dissolved().expect("dissolved") {
        sections.push(claim.block());
    }
    // Forwards, backwards, and each from the middle out
    let orders: Vec<Vec<&Block>> = vec![
        sections.iter().collect(),
        sections.iter().rev().collect(),
        sections.iter().step_by(2).chain(sections.iter().skip(1).step_by(2)).collect(),
        sections.iter().skip(1).step_by(2).rev().chain(sections.iter().step_by(2)).collect(),
    ];
    for (n, order) in orders.into_iter().enumerate() {
        let there = Catalog::open_repo(&scratch.path().join(format!("there-{n}"))).expect("catalog");
        there.set_user(&root.id()).expect("user");
        for block in order {
            there.put_block(block, CidVersion::V1).expect("put");
            assert!(there.claims().expect("claims").is_authorized_current().expect("current"), "order {n}");
        }
        let claims = there.claims().expect("claims");
        assert!(!claims.authorized(&others[0].id()).expect("authorized"), "order {n}");
        assert!(claims.authorized(&others[2].id()).expect("authorized"), "order {n}");
    }
}

/// A key whose chain forks at its start, as a key copied to a fresh repo's
/// would, signing what it alone keeps. What's trusted decides what stays, what
/// doesn't is said beforehand, and the sealed root isn't at stake either way.
#[test]
fn revoking_a_forked_key_keeps_what_its_told_and_says_what_it_wont() {
    let scratch = Scratch::new("revoke-forked");
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let root = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let (seal, _) = repo.seals().expect("seals").into_iter().next().expect("a seal");
    let root_anchor = repo.root_anchor().expect("root").expect("root");
    let old = crate::keys::Key::generate().expect("key");
    repo.certify(&root, &old.id()).expect("certify");
    let (first, second, third) = (raw(b"first"), raw(b"second"), raw(b"third"));
    let keep_of = |block: &Block| Claim::Keep(crate::claim::Keep::new([block.cid().clone().into()]).expect("keep"));
    let mut signs = Vec::new();
    for (n, block) in [&first, &second, &third].into_iter().enumerate() {
        repo.put_block(block, CidVersion::V1).expect("put");
        let claim = keep_of(block);
        repo.put_block(&claim.block(), CidVersion::V1).expect("put");
        let sign = Claim::Sign(crate::claim::Sign::new(&old, [claim.cid()], None, u64::try_from(n).expect("n")).expect("sign"));
        repo.put_block(&sign.block(), CidVersion::V1).expect("put");
        signs.push(sign.cid());
    }
    let claims = repo.claims().expect("claims");
    // The old key's all that keeps the sealed root and root anchor, too
    for target in [&seal, &root_anchor] {
        repo.unkeep(target).expect("unkeep");
        let again = Claim::Keep(crate::claim::Keep::new([target.clone()]).expect("keep").again(1));
        repo.put_block(&again.block(), CidVersion::V1).expect("put");
        let sign = Claim::Sign(crate::claim::Sign::new(&old, [again.cid()], None, 9).expect("sign"));
        repo.put_block(&sign.block(), CidVersion::V1).expect("put");
        assert!(claims.kept(target.multihash()).expect("kept"));
    }

    // What it says of itself
    let said = repo.signed_in(&old.id(), &signs[0]).expect("signed");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].claim, Some(keep_of(&first)));
    assert!(said[0].alone && !said[0].retracted);

    // Trusting no chain costs all it signed; each trusted, that much less. What
    // keeps the sealed root and root anchor isn't a cost
    assert_eq!(repo.revocation_costs(&old.id(), &[]).expect("costs").len(), 3);
    assert_eq!(repo.revocation_costs(&old.id(), &signs[..1]).expect("costs"), [keep_of(&second), keep_of(&third)]);
    assert!(repo.revocation_costs(&old.id(), &signs).expect("costs").is_empty());
    assert!(repo.cutoff_at(&old.id(), 100).is_err(), "a time can't say which chain");

    assert_eq!(repo.revoke_trusting(&root, &old.id(), &signs[..2]).expect("revoke"), 2);
    assert!(!claims.authorized(&old.id()).expect("authorized"));
    assert!(claims.kept(first.cid().multihash()).expect("kept") && claims.kept(second.cid().multihash()).expect("kept"));
    assert!(!claims.kept(third.cid().multihash()).expect("kept"), "as it said");
    assert!(claims.kept(seal.multihash()).expect("kept"), "kept regardless");
    assert!(claims.kept(root_anchor.multihash()).expect("kept"), "kept regardless");
    assert!(repo.root(b"pass").is_ok());
}

/// A claim another authorized key has signed doesn't depend on this one, and
/// a retraction's no loss.
#[test]
fn what_others_sign_or_was_retracted_is_no_cost_of_revoking() {
    let scratch = Scratch::new("revoke-shared");
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let root = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let old = crate::keys::Key::generate().expect("key");
    repo.certify(&root, &old.id()).expect("certify");
    let (shared, retracted) = (raw(b"shared"), raw(b"retracted"));
    for block in [&shared, &retracted] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    let shared_keep = repo.keep(&shared.cid().clone().into()).expect("keep");
    let retracted_keep = repo.keep(&retracted.cid().clone().into()).expect("keep");
    let sign = Claim::Sign(crate::claim::Sign::new(&old, [shared_keep, retracted_keep], None, 1).expect("sign"));
    repo.put_block(&sign.block(), CidVersion::V1).expect("put");
    repo.unkeep(&retracted.cid().clone().into()).expect("unkeep");
    assert!(repo.revocation_costs(&old.id(), &[]).expect("costs").is_empty());
    let said = repo.signed_in(&old.id(), &sign.cid()).expect("signed");
    assert_eq!(said.iter().filter(|claim| claim.retracted).count(), 1);
    assert!(said.iter().all(|claim| !claim.alone));
}

/// Two devices settling a merge the same way and going on from it have no one
/// set in common that says what they had: that's the merge, worked out again,
/// or what one left alone looks changed, and undoes what the other did.
#[test]
fn going_on_from_a_merge_measures_from_the_merge() {
    let scratch = Scratch::new("merge-criss-cross");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let anchor = repo.new_anchor().expect("anchor");
    let set = |files: &[(&str, &str)], at: u64, prev: Vec<Link>, repo: &mut Catalog| -> (Link, Link) {
        let value = tree(repo, &scratch, files);
        let claim = crate::claim::Set::new([anchor.clone()], value.clone(), at).expect("set").after(Some(prev));
        (repo.put_claim(&Claim::Set(claim)).expect("put"), value)
    };
    let (start, _) = set(&[("turns", "first")], 1, Vec::new(), &mut repo);
    // One edits it, then the other, not having seen that, adds something: so
    // the latest they have in common, by itself, is from before the edit
    let (edited, _) = set(&[("turns", "second")], 2, vec![start.clone()], &mut repo);
    let (added, _) = set(&[("turns", "first"), ("other", "other")], 3, vec![start], &mut repo);
    let merge = repo.anchor_value(&anchor).expect("value").expect("merged");
    assert_eq!(repo.anchor_heads(&anchor).expect("heads").len(), 2);
    let read = |name: &str, value: &Link, repo: &Catalog| -> Option<Vec<u8>> {
        let out = scratch.path().join("out");
        let _ = std::fs::remove_dir_all(&out);
        crate::export::get(repo, value, &out).expect("get");
        std::fs::read(out.join(name)).ok()
    };
    assert_eq!(read("turns", &merge, &repo), Some(b"second".to_vec()), "what changed on one side");

    // Each goes on from the merge: one removes the file, the other changes
    // something else
    let (_, _) = set(&[("other", "other")], 4, vec![edited.clone(), added.clone()], &mut repo);
    let (_, _) = set(&[("turns", "second"), ("other", "more")], 5, vec![edited, added], &mut repo);
    let settled = repo.anchor_value(&anchor).expect("value").expect("merged");
    assert_eq!(read("turns", &settled, &repo), None, "the removal stands: the other side left it as it was");
    assert_eq!(read("other", &settled, &repo), Some(b"more".to_vec()));
}

/// A batch that breathes commits as it goes, between files, ending whole.
#[test]
fn a_big_import_lets_others_write_as_it_goes() {
    let scratch = Scratch::new("breathing");
    let repo = scratch.path().join("repo");
    let t = scratch.path().join("t");
    std::fs::create_dir_all(&t).expect("mkdir");
    for n in 0..4 {
        std::fs::write(t.join(format!("small{n}")), format!("small {n}")).expect("write");
        // Kept whole, so its leaves wait on its being settled
        std::fs::write(t.join(format!("big{n}")), vec![u8::try_from(n).expect("n"); 2_000_000]).expect("write");
    }
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let other = Catalog::open_repo(&repo).expect("other");
    let root = catalog.batch_breathing_every(std::time::Duration::ZERO, |catalog| {
        let importer = Importer::default();
        let root = importer.add_path(&t, &mut Copying::new(catalog), &mut |_, _| {}).expect("import").expect("root");
        // Everything before the last file's committed
        assert!(other.has(raw(b"small 0").cid().multihash()).expect("has"), "seen before it's finished");
        Ok::<_, Error>(root)
    }).expect("batch");
    let out = scratch.path().join("out");
    crate::export::get(&catalog, &AnyCid::V1(root.cid), &out).expect("whole");
    assert_eq!(std::fs::read(out.join("big3")).expect("big"), vec![3u8; 2_000_000]);
}

/// A batch that breathes counts from when it has the lock, not from when
/// it asked: one kept for once as it's added, waiting a second on the
/// node's writing, would otherwise breathe at once, letting the block be
/// seen, and copied as the mesh's copies say, before its keep.
#[test]
fn a_breathing_batch_counts_from_when_it_has_the_lock() {
    let scratch = Scratch::new("breathing-waits");
    let repo = scratch.path().join("repo");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let other = Catalog::open_repo(&repo).expect("other");
    let (held, holding) = std::sync::mpsc::channel();
    let db = repo.join("blocks.db");
    let writer = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(db).expect("open");
        conn.execute_batch("BEGIN IMMEDIATE").expect("lock");
        held.send(()).expect("send");
        std::thread::sleep(std::time::Duration::from_millis(1300));
        conn.execute_batch("COMMIT").expect("commit");
    });
    holding.recv().expect("held");
    let kept = raw(b"kept once");
    catalog.batch_breathing_every(std::time::Duration::from_secs(1), |catalog| {
        BlockSink::put(catalog, kept.clone())?;
        catalog.breathe()?;
        assert!(!other.has(kept.cid().multihash())?, "not seen till what's with it is");
        Ok::<_, Error>(())
    }).expect("batch");
    writer.join().expect("writer");
    assert!(other.has(kept.cid().multihash()).expect("has"));
}

/// A failed import leaves what it's committed, every block of it readable.
#[test]
fn a_big_import_that_fails_leaves_only_what_can_be_read() {
    let scratch = Scratch::new("breathing-fails");
    let repo = scratch.path().join("repo");
    let t = scratch.path().join("t");
    std::fs::create_dir_all(&t).expect("mkdir");
    std::fs::write(t.join("big"), vec![7u8; 2_000_000]).expect("write");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let (kept, chunk) = (raw(b"kept"), raw(&vec![7u8; 1 << 18]));
    let failed: Result<()> = catalog.batch_breathing_every(std::time::Duration::ZERO, |catalog| {
        BlockSink::put(catalog, kept.clone()).expect("put");
        let mut sink = Copying::new(catalog);
        sink.begin_file(&t.join("big")).expect("begin");
        let mut offset = 0;
        for _ in 0..7 {
            sink.put_from(chunk.clone(), Provenance::FileRange { path: &t.join("big"), offset }).expect("put");
            offset += 1 << 18;
            // In the middle of a file, it doesn't breathe
            sink.router.breathe().expect("held");
        }
        Err(Error::NoClaims)
    });
    assert!(failed.is_err());
    drop(catalog);
    let again = Catalog::open_repo(&repo).expect("catalog");
    assert!(again.has(kept.cid().multihash()).expect("has"), "committed by the breath before it");
    assert!(!again.has(chunk.cid().multihash()).expect("has"), "said to be here, it couldn't be read");
}

#[test]
fn batches_roll_back() {
    let mut router = router();
    let block = raw(b"hello");
    let result: std::result::Result<(), Error> = router.batch(|router| {
        router.put_block(&block, CidVersion::V1)?;
        Err(Error::Unplaced("deliberate".into()))
    });
    assert!(result.is_err());
    assert!(!router.has(block.cid().multihash()).expect("has"));
    assert!(!RawStore::open(router.db.clone()).expect("store").has(block.cid().multihash()).expect("has"));
}

#[test]
fn persists() {
    let scratch = Scratch::new("store-persist");
    let block = raw(b"hello");
    {
        let router = Catalog::open_repo(scratch.path()).expect("open");
        router.put_block(&block, CidVersion::V1).expect("put");
    }
    let router = Catalog::open_repo(scratch.path()).expect("reopen");
    let cid = AnyCid::V1(block.cid().clone());
    assert_eq!(router.get_block(&cid).expect("get"), Some(block));
}

/// A blob in the shards is its owner's to read alone, kept so as it's
/// written, and those of other modes from before are given it once, on
/// opening.
#[test]
fn blobs_in_the_shards_are_their_owners_to_read_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("shard-modes");
    let big: Vec<u8> = (0..300_000u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
    let file = scratch.path().join("big");
    std::fs::write(&file, &big).expect("write");
    let shards = scratch.path().join("repo/shards");
    let blobs = || files_under(&shards).into_iter().filter(|file| file.parent() != Some(shards.as_path())).collect::<Vec<_>>();
    let modes = || -> Vec<u32> { blobs().iter().map(|blob| std::fs::metadata(blob).expect("meta").permissions().mode() & 0o7777).collect() };
    {
        let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
        Importer::default().add_path(&file, &mut repo, &mut |_, _| {}).expect("import");
    }
    assert_eq!(modes(), [0o400], "as it's written");
    for blob in blobs() {
        std::fs::set_permissions(blob, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    repo.db().conn().execute("DELETE FROM migrations WHERE name = ?1", [super::SHARD_MODES]).expect("as before it");
    drop(repo);
    Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    assert_eq!(modes(), [0o400], "given it on opening");
}

//--------------//
//-[ Backrefs ]-//
//--------------//

fn sorted(mut keys: Vec<Multihash>) -> Vec<Multihash> {
    keys.sort_by_key(Multihash::to_bytes);
    keys
}

fn mh(block: &Block) -> Multihash {
    Multihash::from(block.cid().clone())
}

#[test]
fn backrefs_span_every_store() {
    use crate::model::Ipld;
    let router = router();
    let target = raw(b"hello");
    let link = Ipld::Link(AnyCid::V1(target.cid().clone()));
    // UnixFS rows, JSONB, and raw bytes for what neither will take
    let dir = unixfs::node_block(&[unixfs::Link { hash: target.cid(), name: b"hello", tsize: 5 }], &unixfs::Data::directory());
    let cbor = ipld_block(DAG_CBOR_CODEC, &Ipld::List(vec![link.clone()]));
    let noncanonical = block(DAG_PB_CODEC, &PbNode {
        links: vec![crate::pb::PbLink { hash: target.cid().to_bytes().into(), name: None, tsize: None }],
        data: None,
    }.encode());
    let slash = Ipld::Map([("/".to_owned(), Ipld::String("x".into())), ("to".to_owned(), link)].into_iter().collect());
    let slashy = ipld_block(DAG_CBOR_CODEC, &Ipld::Map(std::iter::once(("/".to_owned(), slash)).collect()));
    for (block, store) in [(&dir, "unixfs"), (&cbor, "ipld"), (&noncanonical, "raw"), (&slashy, "raw")] {
        assert_eq!(router.put_block(block, CidVersion::V1).expect("put"), store, "{}", block.cid());
    }

    let expected = sorted(vec![mh(&dir), mh(&cbor), mh(&noncanonical), mh(&slashy)]);
    assert_eq!(sorted(router.backrefs(target.cid().multihash()).expect("backrefs")), expected);
    // Only what no store indexes itself is in refs
    assert_eq!(count(&router.db, "refs"), 2);
    let linked: i64 = router.db.conn()
        .query_row("SELECT count(*) FROM links l JOIN multihashes t ON t.id = l.target WHERE t.multihash = ?1",
            [target.cid().multihash().to_bytes()], |r| r.get(0))
        .expect("links");
    assert_eq!(linked, 4);
    // And sources come back under the CIDs they were put with
    assert_eq!(router.cids(noncanonical.cid().multihash()).expect("cids"), [AnyCid::V1(noncanonical.cid().clone())]);
}

#[test]
fn links_are_read_under_each_codec() {
    let router = router();
    let target = raw(b"hello");
    let json = format!(r#"[{{"/":"{}"}}]"#, target.cid());
    // The same bytes, as raw and then as dag-json
    let as_raw = block(RAW_CODEC, json.as_bytes());
    let as_json = block(crate::cid::DAG_JSON_CODEC, json.as_bytes());
    assert_eq!(router.put_block(&as_raw, CidVersion::V1).expect("put"), "raw");
    assert!(router.backrefs(target.cid().multihash()).expect("backrefs").is_empty());
    assert_eq!(router.put_block(&as_json, CidVersion::V1).expect("put"), "raw");
    assert_eq!(router.backrefs(target.cid().multihash()).expect("backrefs"), [mh(&as_raw)]);
    assert_eq!(router.cids(as_raw.cid().multihash()).expect("cids").len(), 2);
}

#[test]
fn reindex_rebuilds_refs() {
    let mut router = router();
    let blocks = import_everything(&mut router);
    let raw_pb = block(DAG_PB_CODEC, &PbNode {
        links: vec![crate::pb::PbLink { hash: blocks[0].cid().to_bytes().into(), name: None, tsize: None }],
        data: None,
    }.encode());
    router.put_block(&raw_pb, CidVersion::V1).expect("put");
    let before: Vec<_> = blocks.iter().map(|b| sorted(router.backrefs(b.cid().multihash()).expect("backrefs"))).collect();
    assert!(before.iter().filter(|refs| !refs.is_empty()).count() > 10);

    router.db.conn().execute("DELETE FROM refs", []).expect("forget");
    router.reindex().expect("reindex");
    let after: Vec<_> = blocks.iter().map(|b| sorted(router.backrefs(b.cid().multihash()).expect("backrefs"))).collect();
    assert_eq!(after, before);
    assert_eq!(count(&router.db, "refs"), 1);
}

//------------//
//-[ Claims ]-//
//------------//

use crate::claim::{Claim, Group, Tomb};

fn link(block: &Block) -> crate::model::Link {
    AnyCid::V1(block.cid().clone())
}

fn tag(name: &str) -> crate::model::Link {
    crate::claim::tag(name).expect("tag")
}

/// A claim tagging blocks: dissolved for one, hashed for more.
fn tagging(name: &str, targets: &[&Block]) -> Block {
    Claim::Group(Group::new(targets.iter().map(|b| link(b)), tag(name)).expect("group")).block()
}

fn tomb(claim: &Block) -> Block {
    Claim::Tomb(Tomb::new([link(claim)]).expect("tomb")).block()
}

fn tagged(router: &Catalog, name: &str) -> Vec<crate::model::Link> {
    router.claims().expect("claims").tagged(tag(name).multihash()).expect("tagged")
}

fn by_multihash(mut links: Vec<crate::model::Link>) -> Vec<crate::model::Link> {
    links.sort_by_key(|cid| cid.multihash().to_bytes());
    links
}

#[test]
fn tags_are_rows() {
    let router = router();
    let (a, b, c) = (raw(b"a"), raw(b"b"), raw(b"c"));
    let claims = [tagging("music", &[&a, &b]), tagging("music", &[&c]), tagging("jazz", &[&b])];
    for claim in &claims {
        assert_eq!(router.put_block(claim, CidVersion::V1).expect("put"), "claims");
        assert!(router.has(claim.cid().multihash()).expect("has"));
        // Manifested from rows exactly, or the CID itself
        assert_eq!(router.get_block(&link(claim)).expect("get").as_ref(), Some(claim));
    }
    assert_eq!(count(&router.db, "ipld_blocks"), 0);
    // Only the pair was hashed: the dissolved claims have no multihash but
    // their identities, which is what claims about them target
    assert_eq!(claims.iter().filter(|c| c.cid().hashcode() == 0x12).count(), 1);
    assert_eq!(count(&router.db, "multihashes"), 3 + 2 + 1 + 2);

    // Claims with the same tag combine their targets
    assert_eq!(tagged(&router, "music"), by_multihash(vec![link(&a), link(&b), link(&c)]));
    assert_eq!(tagged(&router, "jazz"), [link(&b)]);
    assert!(tagged(&router, "unheard").is_empty());
    let names: Vec<_> = router.claims().expect("claims").tags(b.cid().multihash()).expect("tags").iter()
        .map(|tag| crate::claim::tag_name(tag).expect("simple").to_owned())
        .collect();
    assert_eq!(names, ["jazz", "music"]);

    // And in SQL, by name
    let names: Vec<String> = router.db.conn()
        .prepare("SELECT DISTINCT name FROM tags ORDER BY name").expect("prepare")
        .query_map([], |r| r.get(0)).expect("query")
        .collect::<rusqlite::Result<_>>().expect("rows");
    assert_eq!(names, ["jazz", "music"]);

    // Claims are backrefs of what they tag and what they tag it with,
    // dissolved ones under their identity CIDs
    assert_eq!(sorted(router.backrefs(b.cid().multihash()).expect("backrefs")), sorted(vec![mh(&claims[0]), mh(&claims[2])]));
    assert_eq!(sorted(router.backrefs(tag("music").multihash()).expect("backrefs")), sorted(vec![mh(&claims[0]), mh(&claims[1])]));
    assert_eq!(router.cids(claims[1].cid().multihash()).expect("cids"), [link(&claims[1])]);
}

#[test]
fn long_tag_names_fit() {
    let router = router();
    let name = "x".repeat(crate::claim::MAX_NAME);
    let a = raw(b"a");
    let claim = tagging(&name, &[&a]);
    // Too big to dissolve, so hashed
    assert_eq!(claim.cid().hashcode(), 0x12);
    router.put_block(&claim, CidVersion::V1).expect("put");
    assert_eq!(tagged(&router, &name), [link(&a)]);
    let names: Vec<String> = router.db.conn()
        .prepare("SELECT name FROM tags").expect("prepare")
        .query_map([], |r| r.get(0)).expect("query")
        .collect::<rusqlite::Result<_>>().expect("rows");
    assert_eq!(names, [name]);
}

#[test]
fn tombs_retract_claims() {
    let router = router();
    let (a, b, c) = (raw(b"a"), raw(b"b"), raw(b"c"));
    let single = tagging("music", &[&a]);
    let pair = tagging("music", &[&b, &c]);
    for claim in [&single, &pair] {
        router.put_block(claim, CidVersion::V1).expect("put");
    }
    assert_eq!(tagged(&router, "music").len(), 3);

    // A dissolved claim is gone at once, and stays gone
    let buried = tomb(&single);
    assert_eq!(buried.cid().hashcode(), 0x00, "a tomb for a dissolved claim dissolves");
    assert_eq!(router.put_block(&buried, CidVersion::V1).expect("put"), "claims");
    assert_eq!(tagged(&router, "music"), by_multihash(vec![link(&b), link(&c)]));
    router.put_block(&single, CidVersion::V1).expect("put again");
    assert_eq!(tagged(&router, "music"), by_multihash(vec![link(&b), link(&c)]));
    assert_eq!(router.backrefs(single.cid().multihash()).expect("backrefs"), [mh(&buried)]);

    // A hashed one stops counting, all of it, but is still a block
    router.put_block(&tomb(&pair), CidVersion::V1).expect("put");
    assert!(tagged(&router, "music").is_empty());
    assert_eq!(router.get_block(&link(&pair)).expect("get").as_ref(), Some(&pair));
    let names: i64 = router.db.conn().query_row("SELECT count(*) FROM tags", [], |r| r.get(0)).expect("count");
    assert_eq!(names, 0);
}

/// What's watched says when each file and directory was last modified,
/// beside the block Kubo would make of it: the first it's seen with, and
/// of any others said, the earliest. An empty one's says nothing.
#[test]
fn what_s_imported_says_when_it_was_modified() {
    let scratch = Scratch::new("import-mtimes");
    let dir = scratch.path().join("t");
    std::fs::create_dir_all(dir.join("sub/none")).expect("mkdir");
    std::fs::write(dir.join("sub/file"), "words").expect("write");
    std::fs::write(dir.join("empty"), "").expect("write");
    let touch = |rel: &str, secs: u64| {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::open(dir.join(rel)).expect("open").set_times(std::fs::FileTimes::new().set_modified(at)).expect("times");
    };
    for (rel, secs) in [("sub/file", 1_000), ("sub/none", 2_000), ("empty", 3_000), ("sub", 4_000), ("", 5_000)] {
        touch(rel, secs);
    }
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let import = |catalog: &mut Catalog| {
        let mut made = std::collections::HashMap::new();
        catalog.batch(|catalog| catalog.import_mounted(&crate::import::Importer::default(), &dir, &mut |path, link| {
            made.insert(path.strip_prefix(std::fs::canonicalize(&dir).expect("path")).expect("under").to_string_lossy().into_owned(), Link::from(link.cid.clone()));
        })).expect("import");
        made
    };
    let made = import(&mut catalog);
    let time = |catalog: &Catalog, rel: &str| catalog.mtime_of(made[rel].multihash()).expect("mtime");
    assert_eq!(["sub/file", "sub", ""].map(|rel| time(&catalog, rel)), [Some(1_000), Some(4_000), Some(5_000)]);
    assert_eq!(["sub/none", "empty"].map(|rel| time(&catalog, rel)), [None; 2]);
    assert_eq!(made["sub/file"], link(&raw(b"words")), "the block's as Kubo's");
    touch("sub/file", 900);
    import(&mut catalog);
    assert_eq!(time(&catalog, "sub/file"), Some(1_000), "only touched");
    for secs in [9_000, 500, 0] {
        catalog.say_mtime(&made["sub/file"], secs).expect("say");
    }
    assert_eq!(time(&catalog, "sub/file"), Some(500));
    assert_eq!(catalog.attrs_of(made["sub/file"].multihash()).expect("attrs")[crate::claim::Attr::MTIME].len(), 3, "each is kept");
}

/// A tomb is forever, so a tag given again is another claim.
#[test]
fn a_tag_taken_away_can_be_given_again() {
    let router = router();
    let a = raw(b"a");
    router.put_block(&a, CidVersion::V1).expect("put");
    for _ in 0..3 {
        let claim = router.tag(&link(&a), &tag("music")).expect("tag");
        assert_eq!(router.tag(&link(&a), &tag("music")).expect("tag"), claim, "once is enough");
        assert_eq!(tagged(&router, "music"), [link(&a)]);
        assert_eq!(router.untag(&link(&a), &tag("music")).expect("untag").len(), 1);
        assert!(tagged(&router, "music").is_empty());
    }
}

#[test]
fn untagging_retags_the_rest() {
    let router = router();
    let (a, b, c) = (raw(b"a"), raw(b"b"), raw(b"c"));
    // Tagged by one claim, as if imported, and by one of its own
    router.put_block(&tagging("music", &[&a, &b, &c]), CidVersion::V1).expect("put");
    router.tag(&link(&a), &tag("music")).expect("tag");

    let tombs = router.untag(&link(&a), &tag("music")).expect("untag");
    assert_eq!(tombs.len(), 2);
    assert_eq!(tagged(&router, "music"), by_multihash(vec![link(&b), link(&c)]));
    // The others are tagged on their own now, so untagging one leaves the other
    router.untag(&link(&b), &tag("music")).expect("untag");
    assert_eq!(tagged(&router, "music"), [link(&c)]);
    assert!(router.untag(&link(&b), &tag("music")).expect("untag").is_empty());
}

#[test]
fn keeps_are_claims_and_can_be_let_go_of() {
    let router = router();
    let (a, b) = (raw(b"kept"), raw(b"also kept"));
    let claims = router.claims().expect("claims");
    let keep = router.keep(&link(&a)).expect("keep");
    // One target: dissolved, its own CID
    assert_eq!(keep.hashcode(), crate::block::IDENTITY);
    assert!(router.holds(&keep).expect("holds"));
    router.keep(&link(&b)).expect("keep");
    assert!(claims.kept(a.cid().multihash()).expect("kept"));
    assert_eq!(claims.keeps().expect("keeps"), by_multihash(vec![link(&a), link(&b)]));
    // Keeps are backrefs, so holders of what's kept hear of them
    assert!(router.backrefs(a.cid().multihash()).expect("backrefs").iter().any(|source| source.code() == crate::block::IDENTITY));

    let tombs = router.unkeep(&link(&a)).expect("unkeep");
    assert_eq!(tombs.len(), 1);
    assert!(!claims.kept(a.cid().multihash()).expect("kept"));
    // Its rows stay, in case the tomb stops counting, but it doesn't count
    assert!(router.holds(&keep).expect("holds"));
    assert_eq!(claims.keeps().expect("keeps"), [link(&b)]);
    assert!(router.unkeep(&link(&a)).expect("unkeep").is_empty());
    // And it isn't brought back
    router.put_block(&crate::claim::dissolved(&keep).expect("claim").block(), CidVersion::V1).expect("put");
    assert!(!claims.kept(a.cid().multihash()).expect("kept"));
}

#[test]
fn whats_missing_under_a_root_is_the_edge_of_whats_here() {
    let router = router();
    let (a, b, c) = (raw(b"a"), raw(b"b"), raw(b"c"));
    let inner = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::List(vec![crate::model::Ipld::Link(link(&b)), crate::model::Ipld::Link(link(&c))]));
    let root = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::List(vec![crate::model::Ipld::Link(link(&a)), crate::model::Ipld::Link(link(&inner))]));
    assert_eq!(router.missing_under(&link(&root)).expect("missing"), [link(&root)]);
    for block in [&root, &a, &b] {
        router.put_block(block, CidVersion::V1).expect("put");
    }
    // What's under what's missing isn't known to be missing
    assert_eq!(router.missing_under(&link(&root)).expect("missing"), [link(&inner)]);
    router.put_block(&inner, CidVersion::V1).expect("put");
    assert_eq!(router.missing_under(&link(&root)).expect("missing"), [link(&c)]);
    router.put_block(&c, CidVersion::V1).expect("put");
    assert!(router.missing_under(&link(&root)).expect("missing").is_empty());
    // A keep is a dissolved claim, walked into from its own CID
    let keep = router.keep(&link(&root)).expect("keep");
    assert!(router.missing_under(&keep).expect("missing").is_empty());
}

#[test]
fn a_repo_whose_keeps_stopped_at_frontiers_is_refused_till_theyre_let_go() {
    // As older builds kept a keep's frontier, made here by hand
    let frontiers = |rows: &str| {
        let db = Db::memory().expect("db");
        db.conn().execute_batch(&format!("CREATE TABLE keep_beyond (claim INTEGER, target INTEGER, prefix BLOB); {rows}")).expect("frontiers");
        db
    };
    let none = frontiers("");
    ClaimStore::open(none.clone()).expect("no keep stopped at one");
    assert!(!none.conn().prepare("SELECT 1 FROM sqlite_schema WHERE name = 'keep_beyond'").expect("prepare").exists([]).expect("exists"), "its table's gone");
    let some = frontiers("INSERT INTO keep_beyond VALUES (1, 1, x''), (1, 2, x'')");
    let Err(e) = ClaimStore::open(some) else { panic!("a keep stopped at one, opened") };
    assert!(e.to_string().contains("stop at a frontier (1)"), "{e}");
}

#[test]
fn whats_let_go_of_can_be_kept_again() {
    let router = router();
    let a = raw(b"kept twice");
    let claims = router.claims().expect("claims");
    let first = router.keep(&link(&a)).expect("keep");
    router.unkeep(&link(&a)).expect("unkeep");
    assert!(!claims.kept(a.cid().multihash()).expect("kept"));
    // The same keep is tombed for good, so it's kept a second time
    let second = router.keep(&link(&a)).expect("keep");
    assert_ne!(second, first);
    assert!(claims.kept(a.cid().multihash()).expect("kept"));
    let Some(Claim::Keep(keep)) = crate::claim::dissolved(&second) else { panic!("a dissolved keep") };
    assert_eq!(keep.n(), 1);
    assert_eq!(claims.keeping(a.cid().multihash()).expect("keeping"), std::slice::from_ref(&second));
    // And again
    router.unkeep(&link(&a)).expect("unkeep");
    assert!(!claims.kept(a.cid().multihash()).expect("kept"));
    let third = router.keep(&link(&a)).expect("keep");
    assert!(claims.kept(a.cid().multihash()).expect("kept"));
    assert_eq!(claims.keeping(a.cid().multihash()).expect("keeping"), [third]);
}

#[test]
fn anchors_are_what_they_were_last_set_to() {
    let router = router();
    let anchor = router.new_anchor().expect("anchor");
    assert!(crate::claim::is_anchor(&anchor));
    assert!(!crate::claim::is_anchor(&crate::claim::tag("anchor").expect("tag")));
    assert_ne!(router.new_anchor().expect("anchor"), anchor, "each its own");
    assert_eq!(router.anchor_value(&anchor).expect("value"), None);

    let (leaf1, leaf2) = (raw(b"first leaf"), raw(b"second leaf"));
    let v1 = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::List(vec![crate::model::Ipld::Link(link(&leaf1))]));
    let v2 = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::List(vec![crate::model::Ipld::Link(link(&leaf2))]));
    for block in [&leaf1, &leaf2, &v1, &v2] {
        router.put_block(block, CidVersion::V1).expect("put");
    }
    router.set_anchor(&anchor, &link(&v1)).expect("set");
    router.keep(&anchor).expect("keep");
    assert_eq!(router.anchor_value(&anchor).expect("value"), Some(link(&v1)));
    assert!(router.referenced(v1.cid().multihash()).expect("referenced"), "what a kept anchor is");
    assert!(router.kept_under(leaf1.cid().multihash()).expect("kept"));
    assert!(router.missing_under(&anchor).expect("missing").is_empty());

    // Set again within the second, it's still the latest
    let second = router.set_anchor(&anchor, &link(&v2)).expect("set");
    assert_eq!(router.anchor_value(&anchor).expect("value"), Some(link(&v2)));
    assert!(router.referenced(v1.cid().multihash()).expect("referenced"), "nor what it was");
    assert!(router.kept_under(leaf1.cid().multihash()).expect("kept"));
    assert!(router.kept_under(leaf2.cid().multihash()).expect("kept"));
    let history: Vec<Link> = router.anchor_history(&anchor).expect("history").into_iter().map(|(_, value)| value).collect();
    assert_eq!(history, [link(&v1), link(&v2)]);
    assert_eq!(router.claims().expect("claims").anchors().expect("anchors"), [(anchor.clone(), link(&v2))]);

    // Retracting the latest set makes it what it was
    let tomb = Claim::Tomb(Tomb::new([second]).expect("tomb"));
    router.put_block(&tomb.block(), CidVersion::V1).expect("tomb");
    assert_eq!(router.anchor_value(&anchor).expect("value"), Some(link(&v1)));

    // An anchor nothing keeps or names still holds what it is, till it's
    // tombed
    let loose = router.new_anchor().expect("anchor");
    router.set_anchor(&loose, &link(&v2)).expect("set");
    assert!(router.referenced(v2.cid().multihash()).expect("referenced"));
    router.drop_anchor(&loose).expect("drop").expect("tomb");
    assert!(!router.referenced(v2.cid().multihash()).expect("referenced"));
    assert_eq!(router.drop_anchor(&loose).expect("drop"), None, "nothing left of it to tomb");
}

#[test]
fn claims_tables_from_before_keeps_take_them() {
    let db = Db::memory().expect("db");
    db.conn()
        .execute_batch(
            "CREATE TABLE claims (
                 id INTEGER PRIMARY KEY,
                 claim INTEGER UNIQUE REFERENCES multihashes (id),
                 kind TEXT NOT NULL CHECK (kind IN ('group', 'tomb'))
             );
             INSERT INTO claims (kind) VALUES ('group');",
        )
        .expect("old schema");
    assert!(db.conn().execute("INSERT INTO claims (kind) VALUES ('keep')", []).is_err());
    let router = Catalog::standard(db.clone()).expect("open");
    router.keep(&link(&raw(b"kept"))).expect("keep");
    let kinds: Vec<String> = db.conn().prepare("SELECT kind FROM claims ORDER BY id").expect("prepare")
        .query_map([], |row| row.get(0)).expect("query").collect::<rusqlite::Result<_>>().expect("rows");
    assert_eq!(kinds, ["group", "keep"]);
    assert!(db.conn().execute("INSERT INTO claims (kind) VALUES ('neither')", []).is_err(), "still checked");
    let check: String = db.conn().query_row("PRAGMA integrity_check", [], |row| row.get(0)).expect("check");
    assert_eq!(check, "ok");
}

#[test]
fn tags_keep_target_cids() {
    let router = router();
    let dir = unixfs::node_block(&[], &unixfs::Data::directory());
    let v0 = crate::model::Link::decode(&dir.cid().multihash().to_bytes()).expect("cidv0");
    let claim = Claim::Group(Group::new([v0.clone(), link(&dir)], tag("empty")).expect("group")).block();
    router.put_block(&claim, CidVersion::V1).expect("put");
    assert_eq!(router.get_block(&link(&claim)).expect("get"), Some(claim));
    let tagged = tagged(&router, "empty");
    assert_eq!(tagged.len(), 2);
    assert_eq!(router.claims().expect("claims").all_tags().expect("tags"), [tag("empty")]);
    assert!(tagged.contains(&v0));
}

#[test]
fn claims_store_declines_what_isnt_a_claim() {
    use crate::model::Ipld;
    let store = ClaimStore::open(Db::memory().expect("db")).expect("store");
    let claim = tagging("t", &[&raw(b"a")]);
    // The same bytes under another codec, and dag-cbor that isn't a claim
    assert_eq!(store.put(&block(RAW_CODEC, claim.data())).expect("put"), Put::Declined);
    assert_eq!(store.put(&ipld_block(DAG_CBOR_CODEC, &sample())).expect("put"), Put::Declined);
    let other = Ipld::Map(std::iter::once(("claim".to_owned(), Ipld::String("same".into()))).collect());
    assert_eq!(store.put(&ipld_block(DAG_CBOR_CODEC, &other)).expect("put"), Put::Declined);
    // An identity CID for a claim that should be hashed
    let pair = tagging("t", &[&raw(b"a"), &raw(b"b")]);
    let identity: Block = Block::identity(DAG_CBOR_CODEC, pair.data().into()).expect("fits");
    assert_eq!(store.put(&identity).expect("put"), Put::Declined);
    assert_eq!(store.put(&claim).expect("put"), Put::Stored);
}

#[test]
fn identity_blocks_are_never_kept() {
    let router = router();
    let block: Block = Block::identity(RAW_CODEC, b"hello"[..].into()).expect("fits");
    assert_eq!(router.put_block(&block, CidVersion::V1).expect("put"), "identity");
    assert!(router.has(block.cid().multihash()).expect("has"));
    assert_eq!(router.get_block(&link(&block)).expect("get"), Some(block));
    assert_eq!(count(&router.db, "multihashes"), 0);
}

//------------//
//-[ Offset ]-//
//------------//

/// Import with provenance, as `hk add --nocopy` does.
fn import_in_place(router: &mut Catalog, path: &std::path::Path) -> crate::dag::DagLink {
    let importer = Importer { chunk_size: 64, ..Importer::default() };
    importer.add_path(path, &mut InPlace::new(router), &mut |_, _| {}).expect("import").expect("root")
}

fn content(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).expect("byte") ^ seed).collect()
}

#[test]
fn files_imported_in_place_which_change_are_forgotten() {
    let scratch = Scratch::new("offset-changed");
    let (file, other) = (scratch.path().join("file"), scratch.path().join("other"));
    std::fs::write(&file, content(1000, 0)).expect("write");
    std::fs::write(&other, content(1000, 7)).expect("write");
    let mut router = router();
    import_in_place(&mut router, &file);
    import_in_place(&mut router, &other);
    // Nothing's changed yet
    assert!(router.forget_changed(&router.external_files(None).expect("files")).expect("forget").is_empty());
    assert_eq!(router.external_files(Some(1)).expect("sample").len(), 1);

    std::fs::write(&file, content(1000, 1)).expect("change");
    let lost = router.forget_changed(&router.external_at(&file.canonicalize().expect("path")).expect("files")).expect("forget");
    assert_eq!(lost.len(), 16);
    assert!(lost.iter().all(|leaf| !router.has(leaf.as_ref()).expect("has")));
    assert_eq!(router.external_files(None).expect("files").len(), 1, "the other's unchanged");
    assert_eq!(count(&router.db, "offset_ranges"), 16);
}

#[test]
fn whats_kept_too_isnt_lost_with_the_original() {
    let scratch = Scratch::new("shards-changed");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    import_copying(&mut router, &file);
    import_in_place(&mut router, &file);
    std::fs::remove_file(&file).expect("remove");
    assert!(router.forget_changed(&router.external_files(None).expect("files")).expect("forget").is_empty());
    assert!(router.external_files(None).expect("files").is_empty());
    assert_eq!(forms(&router), [("claims".to_owned(), 1), ("offset".to_owned(), 16), ("unixfs".to_owned(), 1)]);
}

#[test]
fn files_imported_in_place_are_mounted_on_anchors() {
    let scratch = Scratch::new("offset-mounted");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = router();
    let importer = Importer { chunk_size: 64, ..Importer::default() };
    let (mount, first) = router.import_mounted(&importer, &file, &mut |_, _| {}).expect("import");
    assert!(crate::claim::is_anchor(&mount.anchor));
    assert_eq!(mount.path, file.canonicalize().expect("path"));
    assert_eq!((mount.chunk_size, mount.hidden), (64, false));
    router.keep(&mount.anchor).expect("keep");
    assert_eq!(router.anchor_value(&mount.anchor).expect("value"), Some(first.clone()));
    assert!(router.referenced(first.multihash()).expect("referenced"));

    // Importing it again unchanged changes nothing
    assert_eq!(router.remount(&mount).expect("remount"), first);
    assert_eq!(router.anchor_history(&mount.anchor).expect("history").len(), 1);

    // Changed, it's mounted on the same anchor, which is the new version
    std::fs::write(&file, content(1000, 3)).expect("change");
    let second = router.remount(&mount).expect("remount");
    assert_ne!(second, first);
    assert_eq!(router.mounts().expect("mounts"), std::slice::from_ref(&mount));
    assert_eq!(router.anchor_value(&mount.anchor).expect("value"), Some(second.clone()));
    assert!(router.referenced(second.multihash()).expect("referenced"));
    assert!(router.referenced(first.multihash()).expect("referenced"), "what it was, till that's forgotten");
    assert_eq!(router.mounts_over(&mount.path).expect("over"), std::slice::from_ref(&mount));
    assert!(router.mounts_over(scratch.path()).expect("over").is_empty(), "a parent isn't under it");
}

#[test]
fn keeps_leaves_in_place() {
    let scratch = Scratch::new("offset-in-place");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = router();
    let root = import_in_place(&mut router, &file);

    // 16 leaves in the file, one node as rows, and no copies
    assert_eq!(forms(&router), [("offset".to_owned(), 16), ("unixfs".to_owned(), 1)]);
    assert_eq!(count(&router.db, "raw_blocks"), 0);

    let mut out = Vec::new();
    crate::export::cat(&router, &AnyCid::V1(root.cid), &mut out).expect("cat");
    assert_eq!(out, content(1000, 0));
}

#[test]
fn changed_files_are_stale() {
    let scratch = Scratch::new("offset-stale");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(200, 0)).expect("write");
    let mut router = router();
    let root = import_in_place(&mut router, &file);
    let cid = AnyCid::V1(root.cid);

    // Same size, different bytes
    std::fs::write(&file, content(200, 1)).expect("rewrite");
    let mut out = Vec::new();
    let err = crate::export::cat(&router, &cid, &mut out).expect_err("stale");
    assert!(err.to_string().contains("changed since it was added"), "{err}");

    // Importing it again keeps the new leaves, and the old ones stay stale
    let new = import_in_place(&mut router, &file);
    let mut out = Vec::new();
    crate::export::cat(&router, &AnyCid::V1(new.cid), &mut out).expect("cat");
    assert_eq!(out, content(200, 1));
    std::fs::remove_file(&file).expect("remove");
    assert!(crate::export::cat(&router, &cid, &mut Vec::new()).is_err());
}

#[test]
fn blocks_are_served_from_any_unchanged_file() {
    let scratch = Scratch::new("offset-copies");
    let (a, b) = (scratch.path().join("a"), scratch.path().join("b"));
    std::fs::write(&a, content(300, 0)).expect("write");
    std::fs::write(&b, content(300, 0)).expect("write");
    let mut router = router();
    let root = import_in_place(&mut router, &a);
    assert_eq!(import_in_place(&mut router, &b).cid, root.cid);
    // Five leaves, each a range of one blob found at both paths
    assert_eq!((count(&router.db, "offset_ranges"), count(&router.db, "external_files")), (5, 2));

    std::fs::write(&b, content(300, 9)).expect("change b");
    let mut out = Vec::new();
    crate::export::cat(&router, &AnyCid::V1(root.cid.clone()), &mut out).expect("from a");
    assert_eq!(out, content(300, 0));
    std::fs::remove_file(&a).expect("remove a");
    assert!(crate::export::cat(&router, &AnyCid::V1(root.cid), &mut Vec::new()).is_err());
}

#[test]
fn offset_store_needs_provenance() {
    let scratch = Scratch::new("offset-provenance");
    let file = scratch.path().join("file");
    std::fs::write(&file, b"hello world").expect("write");
    let fingerprint = Fingerprint::read(&file).expect("fingerprint");
    let store = OffsetStore::open(Db::memory().expect("db"), None).expect("store");
    let hello = raw(b"hello");
    let at = |offset| Provenance::FileRange { path: &file, offset };
    let blob = raw(b"hello world");
    let settle = |len| store.settle(&file, blob.cid().multihash(), len, &Location::External { path: &file, fingerprint });

    assert_eq!(store.put(&hello).expect("put"), Put::Declined);
    assert_eq!(store.put_from(&hello, Provenance::Unknown).expect("put"), Put::Declined);
    // Not a raw block
    assert_eq!(store.put_from(&block(DAG_PB_CODEC, b"hello"), at(0)).expect("put"), Put::Declined);

    // Pending until settled, and past the end of the file it won't settle
    assert_eq!(store.put_from(&hello, at(7)).expect("put"), Put::Stored);
    assert!(settle(11).is_err());
    assert_eq!(store.get(hello.cid().multihash()).expect("get"), None);
    assert_eq!(store.put_from(&hello, at(0)).expect("put"), Put::Stored);
    assert_eq!(settle(11).expect("settle"), 1);
    assert_eq!(store.get(hello.cid().multihash()).expect("get").as_deref(), Some(&b"hello"[..]));

    // Provenance is trusted, and the router's re-hash is what catches a lie
    let world = raw(b"world");
    assert_eq!(store.put_from(&world, at(0)).expect("put"), Put::Stored);
    assert_eq!(settle(11).expect("settle"), 2);
    assert_eq!(store.get(world.cid().multihash()).expect("get").as_deref(), Some(&b"hello"[..]));
}

#[test]
fn leaves_must_be_the_whole_file_in_order() {
    let mut whole = Whole::default();
    whole.push(0, b"hello ").expect("first");
    assert!(whole.push(0, b"world").is_err());
    assert!(whole.push(7, b"world").is_err());
    whole.push(6, b"world").expect("next");
    assert_eq!(whole.finish(), Multihash::from(raw(b"hello world").cid().clone()));
}

#[test]
fn copying_forgets_provenance() {
    let scratch = Scratch::new("offset-copying");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(100, 0)).expect("write");
    let mut router = router();
    let importer = Importer { chunk_size: 64, ..Importer::default() };
    importer.add_path(&file, &mut Copying::new(&mut router), &mut |_, _| {}).expect("import");
    assert_eq!(forms(&router), [("raw".to_owned(), 2), ("unixfs".to_owned(), 1)]);
}

//------------//
//-[ Shards ]-//
//------------//

/// A router whose shards keep files over 100 bytes.
fn sharded(scratch: &Scratch) -> Catalog {
    let db = Db::memory().expect("db");
    let mut shards = ShardStore::open(db.clone(), &scratch.path().join("shards")).expect("shards");
    shards.threshold = Some(100);
    Catalog::with_shards(db, Some(shards)).expect("router")
}

/// Import as `hk add` does, copying.
fn import_copying(router: &mut Catalog, path: &std::path::Path) -> crate::dag::DagLink {
    let importer = Importer { chunk_size: 64, ..Importer::default() };
    importer.add_path(path, &mut Copying::new(router), &mut |_, _| {}).expect("import").expect("root")
}

/// Every file under a directory, however deep, but those holokeep keeps
/// beside the blocks, named with a dot, and what's in directories so named
/// (`.temp`, `.parts`, `.stamps`, stamps).
fn files_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten() {
        let path = entry.expect("entry").path();
        if path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.')) {
            continue;
        }
        if path.is_dir() { files.extend(files_under(&path)) } else { files.push(path) }
    }
    files.sort();
    files
}

/// Every file kept in the shards.
fn kept_files(scratch: &Scratch) -> Vec<std::path::PathBuf> {
    files_under(&scratch.path().join("shards")).into_iter().filter(|file| file.parent() != Some(&scratch.path().join("shards"))).collect()
}

/// Every part of a kept file in the shards.
fn part_files(scratch: &Scratch) -> Vec<std::path::PathBuf> {
    files_under(&scratch.path().join("shards/.parts"))
}

/// Where flatfs would keep a blob: base32upper, next-to-last/2, nested a
/// level for each character.
fn shard_path(scratch: &Scratch, data: &[u8]) -> std::path::PathBuf {
    let key = multibase::Base::Base32Upper.encode(raw(data).cid().multihash().to_bytes());
    let shard = key.get(key.len().saturating_sub(3)..key.len().saturating_sub(1)).expect("shard");
    let (first, second) = shard.split_at(1);
    scratch.path().join("shards").canonicalize().expect("dir").join(first).join(second).join(format!("{key}.data"))
}

#[test]
fn keeps_large_files_whole() {
    let scratch = Scratch::new("shards-whole");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    let root = import_copying(&mut router, &file);

    // Leaves as ranges of the kept file, the node as rows, and no copies
    assert_eq!(forms(&router), [("claims".to_owned(), 1), ("offset".to_owned(), 16), ("unixfs".to_owned(), 1)]);
    assert_eq!(count(&router.db, "raw_blocks"), 0);
    assert_eq!(count(&router.db, "shard_roots"), 1);

    // Named by its multihash as flatfs would, and read-only
    let kept = kept_files(&scratch);
    assert_eq!(kept, [shard_path(&scratch, &content(1000, 0))]);
    assert!(std::fs::metadata(&kept[0]).expect("metadata").permissions().readonly());
    assert_eq!(std::fs::read(&kept[0]).expect("read"), content(1000, 0));

    // The original is the user's to change
    std::fs::remove_file(&file).expect("remove");
    let mut out = Vec::new();
    crate::export::cat(&router, &AnyCid::V1(root.cid), &mut out).expect("cat");
    assert_eq!(out, content(1000, 0));
}

/// A kept file says it's the same as its root, read as a file, so its
/// whole multihash names it for anyone; and what was kept before files
/// said so says it once a key's there to say it with.
#[test]
fn kept_files_are_said_to_be_the_same_as_their_roots() {
    let scratch = Scratch::new("shards-same");
    let (file, small) = (scratch.path().join("file"), scratch.path().join("small"));
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    let root: Link = import_copying(&mut router, &file).cid.into();
    let whole: Link = raw(&content(1000, 0)).cid().clone().into();
    let said = || router.same_as(&root).expect("same as");
    assert_eq!(said(), [(Some(crate::same::UNIXFS.to_owned()), vec![whole.clone()])]);
    assert_eq!(router.same_as(&whole).expect("same as"), [(Some(crate::same::UNIXFS.to_owned()), vec![root.clone()])]);

    // As before files said so
    router.db.conn().execute_batch(
        "DELETE FROM blocks WHERE block IN (SELECT claim FROM claims WHERE kind = 'same');
         DELETE FROM claims WHERE kind = 'same';",
    ).expect("delete");
    assert!(said().is_empty());
    assert_eq!(router.say_kept_roots().expect("say"), 1);
    assert_eq!(said(), [(Some(crate::same::UNIXFS.to_owned()), vec![whole])]);

    // A file of one chunk, kept whole, is its root, with nothing to say
    std::fs::write(&small, content(500, 1)).expect("write");
    let importer = Importer { chunk_size: 1000, ..Importer::default() };
    let one: Link = importer.add_path(&small, &mut Copying::new(&mut router), &mut |_, _| {}).expect("import").expect("root").cid.into();
    assert_eq!(one, raw(&content(500, 1)).cid().clone().into());
    assert!(router.same_as(&one).expect("same as").is_empty());
}

/// A file whose leaves came as blocks of their own, each a file in the
/// shards, as fetched from a member, is kept whole once it's rehomed: one
/// file, its leaves ranges of it, said to be the same as its root.
#[test]
fn files_of_a_block_a_leaf_are_kept_whole_once_rehomed() {
    let scratch = Scratch::new("shards-rehome");
    let mut router = sharded(&scratch);
    let data = content(1000, 3);
    let importer = Importer { chunk_size: 200, ..Importer::default() };
    let root: Link = importer.add_file(&data[..], &mut router).expect("add").cid.into();
    assert_eq!(forms(&router), [("flatfs".to_owned(), 5), ("unixfs".to_owned(), 1)]);
    assert_eq!(kept_files(&scratch).len(), 5, "a file a leaf");

    assert_eq!(router.rehome(u64::MAX).expect("rehome"), crate::store::Rehomed { files: 1, bytes: 1000 });
    assert_eq!(forms(&router), [("claims".to_owned(), 1), ("offset".to_owned(), 5), ("unixfs".to_owned(), 1)]);
    assert_eq!(kept_files(&scratch), [shard_path(&scratch, &data)]);
    let whole: Link = raw(&data).cid().clone().into();
    assert_eq!(router.same_as(&root).expect("same as"), [(Some(crate::same::UNIXFS.to_owned()), vec![whole])]);
    let mut out = Vec::new();
    crate::export::cat(&router, &root, &mut out).expect("cat");
    assert_eq!(out, data);
    assert_eq!(router.rehome(u64::MAX).expect("rehome"), crate::store::Rehomed::default(), "once");
}

/// A file of one leaf in the shards, under a node of its own (as a
/// bigger chunker or another importer makes one), is already whole: that
/// leaf's file is the whole file's, so rehoming leaves it be rather than
/// keeping it as itself and then letting itself go.
#[test]
fn a_file_of_one_leaf_in_the_shards_is_left_as_it_is() {
    let scratch = Scratch::new("shards-rehome-one");
    let mut router = sharded(&scratch);
    let data = content(1000, 7);
    let importer = Importer { chunk_size: 1000, ..Importer::default() };
    let leaf = importer.add_file(&data[..], &mut router).expect("add");
    assert_eq!(Link::from(leaf.cid.clone()), raw(&data).cid().clone().into(), "a block, its own file");
    let root: Link = crate::dag::file_node(std::slice::from_ref(&leaf), crate::unixfs::Meta::default(), &mut router).expect("node").cid.into();
    assert_eq!(kept_files(&scratch), [shard_path(&scratch, &data)]);

    router.rehome(u64::MAX).expect("rehome");
    assert_eq!(kept_files(&scratch), [shard_path(&scratch, &data)], "still there");
    let mut out = Vec::new();
    crate::export::cat(&router, &root, &mut out).expect("cat");
    assert_eq!(out, data);
    assert_eq!(router.rehome(u64::MAX).expect("rehome"), crate::store::Rehomed::default());
}

/// Ranges of a kept file that's gone, as one let go of by mistake leaves,
/// are forgotten, so what was only those ranges is no longer here and is
/// fetched back; those of files still there aren't, even where the shards
/// have yet to catch up with one.
#[test]
fn ranges_of_kept_files_that_are_gone_are_forgotten() {
    let scratch = Scratch::new("shards-gone");
    let mut router = sharded(&scratch);
    let importer = Importer { chunk_size: 200, ..Importer::default() };
    let (gone, kept, uncaught) = (content(1000, 8), content(1000, 9), content(1000, 10));
    let roots: Vec<Link> = [&gone, &kept, &uncaught].iter().map(|data| importer.add_file(&data[..], &mut router).expect("add").cid.into()).collect();
    assert_eq!(router.rehome(u64::MAX).expect("rehome").files, 3);
    assert!(router.forget_gone_kept().expect("forget").is_empty(), "all there");

    let owned = |data: &[u8]| Multihash::decode(&raw(data).cid().multihash().to_bytes()).expect("multihash");
    let blob = |data: &[u8]| owned(data);
    router.shards.as_ref().expect("shards").forget(blob(&gone).as_ref()).expect("forget");
    let uncaught_id = router.db.lookup(blob(&uncaught).as_ref()).expect("lookup").expect("id");
    router.db.conn().execute("DELETE FROM shard_files WHERE blob = ?1", [uncaught_id]).expect("uncache");
    let leaves = |data: &[u8]| -> Vec<Multihash> { data.chunks(200).map(owned).collect() };
    assert!(leaves(&gone).iter().all(|leaf| router.has(leaf.as_ref()).expect("has")), "said to be here, though it isn't");

    let mut lost = router.forget_gone_kept().expect("forget");
    lost.sort_by_key(Multihash::to_bytes);
    let mut expected = leaves(&gone);
    expected.sort_by_key(Multihash::to_bytes);
    assert_eq!(lost, expected);
    assert!(leaves(&gone).iter().all(|leaf| !router.has(leaf.as_ref()).expect("has")), "no longer here");
    let mut out = Vec::new();
    crate::export::cat(&router, roots.get(1).expect("kept"), &mut out).expect("cat");
    assert_eq!(out, kept);
    assert!(leaves(&uncaught).iter().all(|leaf| router.has(leaf.as_ref()).expect("has")), "its file's there, for a rescan to find");
    assert!(router.forget_gone_kept().expect("forget").is_empty(), "once");
}

/// A kept file is read by its whole CID, which isn't a block, through
/// the root it's said to be the same as: whole, in part, or written out.
/// What's read that way whole is checked, so a same claim that's wrong
/// fails rather than passing for the file.
#[test]
fn a_whole_cid_is_read_through_a_layout_said_to_be_the_same() {
    let scratch = Scratch::new("shards-whole-cid");
    let file = scratch.path().join("file");
    let data = content(1000, 5);
    std::fs::write(&file, &data).expect("write");
    let mut router = sharded(&scratch);
    let root: Link = import_copying(&mut router, &file).cid.into();
    let whole: Link = raw(&data).cid().clone().into();
    assert!(!router.has(whole.multihash()).expect("has"), "not a block");

    let mut out = Vec::new();
    crate::export::cat(&router, &whole, &mut out).expect("cat");
    assert_eq!(out, data);
    assert!(matches!(crate::export::stat(&router, &whole).expect("stat"), crate::export::Kind::File(1000, _)));
    assert_eq!(crate::export::read_at(&router, &whole, 500, 100).expect("read"), &data[500..600]);
    let dest = scratch.path().join("out");
    crate::export::get(&router, &whole, &dest).expect("get");
    assert_eq!(std::fs::read(&dest).expect("read"), data);

    // Said wrongly, by a claim made without checking
    let other = content(1000, 6);
    let wrong: Link = raw(&other).cid().clone().into();
    let same = crate::claim::Same::new([root, wrong.clone()], Some(crate::same::UNIXFS.to_owned())).expect("same");
    router.put_claim(&Claim::Same(same)).expect("put");
    let mut out = Vec::new();
    assert!(crate::export::cat(&router, &wrong, &mut out).is_err(), "what's read isn't it");
    let dest = scratch.path().join("wrong");
    assert!(crate::export::get(&router, &wrong, &dest).is_err());
    assert!(!dest.exists(), "taken away");
}

#[test]
fn small_files_are_copied_as_blocks() {
    let scratch = Scratch::new("shards-small");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(100, 0)).expect("write");
    let mut router = sharded(&scratch);
    import_copying(&mut router, &file);
    assert_eq!(forms(&router), [("raw".to_owned(), 2), ("unixfs".to_owned(), 1)]);
    assert!(kept_files(&scratch).is_empty());
}

#[test]
fn identical_files_are_kept_once() {
    let scratch = Scratch::new("shards-dedup");
    let (a, b) = (scratch.path().join("a"), scratch.path().join("b"));
    std::fs::write(&a, content(300, 0)).expect("write");
    std::fs::write(&b, content(300, 0)).expect("write");
    let mut router = sharded(&scratch);
    let root = import_copying(&mut router, &a);
    assert_eq!(import_copying(&mut router, &b).cid, root.cid);
    assert_eq!(kept_files(&scratch).len(), 1);
    assert_eq!((count(&router.db, "offset_ranges"), count(&router.db, "shard_files")), (5, 1));
    assert_eq!(count(&router.db, "shard_roots"), 1);
}

#[test]
fn kept_files_arent_blocks() {
    let scratch = Scratch::new("shards-not-blocks");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(300, 0)).expect("write");
    let mut router = sharded(&scratch);
    import_copying(&mut router, &file);
    let whole = raw(&content(300, 0));
    let before = router.stats().expect("stats");
    assert!(!router.has(whole.cid().multihash()).expect("has"));
    router.reindex().expect("reindex");
    assert!(!router.has(whole.cid().multihash()).expect("has"));
    assert_eq!(router.stats().expect("stats"), before);
}

#[test]
fn large_blocks_are_kept_as_files() {
    let scratch = Scratch::new("shards-blocks");
    let router = sharded(&scratch);
    let (small, large) = (raw(&content(100, 0)), raw(&content(101, 0)));
    assert_eq!(router.put_block(&small, CidVersion::V1).expect("put"), "raw");
    assert_eq!(router.put_block(&large, CidVersion::V1).expect("put"), "flatfs");
    assert_eq!(kept_files(&scratch), [shard_path(&scratch, &content(101, 0))]);
    assert_eq!(router.get_block(&AnyCid::V1(large.cid().clone())).expect("get"), Some(large.clone()));

    // The cache is rebuilt from the directory, ignoring what isn't a blob
    std::fs::write(scratch.path().join("shards").join("stray"), b"").expect("stray");
    router.db.conn().execute("DELETE FROM shard_files", []).expect("forget");
    router.reindex().expect("reindex");
    assert_eq!(router.store_of(large.cid().multihash()).expect("store"), Some("flatfs".to_owned()));
    assert_eq!(count(&router.db, "shard_files"), 1);
}

#[test]
fn kept_files_nothing_uses_are_let_go() {
    let scratch = Scratch::new("shards-unused");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(300, 0)).expect("write");
    let mut router = sharded(&scratch);
    // Its leaves are already blocks of their own...
    let shards = router.shards.take();
    import_copying(&mut router, &file);
    router.shards = shards;
    // ...so a kept copy would be served by nothing
    import_copying(&mut router, &file);
    assert!(kept_files(&scratch).is_empty());
    assert_eq!(count(&router.db, "shard_files"), 0);
}

#[test]
fn missing_kept_files_are_reported() {
    let scratch = Scratch::new("shards-missing");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(300, 0)).expect("write");
    let mut router = sharded(&scratch);
    let root = import_copying(&mut router, &file);
    for kept in kept_files(&scratch) {
        std::fs::remove_file(kept).expect("remove");
    }
    let err = crate::export::cat(&router, &AnyCid::V1(root.cid), &mut Vec::new()).expect_err("missing");
    assert!(err.to_string().contains("which is missing"), "{err}");
}

/// A kept file's leaves, in order.
fn kept_leaves(router: &Catalog, data: &[u8]) -> Vec<Multihash> {
    let offsets = router.offsets.as_ref().expect("offsets");
    offsets.ranges_of(raw(data).cid().multihash()).expect("ranges").into_iter().map(|(leaf, _)| leaf).collect()
}

#[test]
fn kept_files_go_whole_when_their_leaves_all_do() {
    let scratch = Scratch::new("shards-drop-whole");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    import_copying(&mut router, &file);
    let leaves = kept_leaves(&router, &content(1000, 0));
    assert_eq!(leaves.len(), 16);
    let own = router.droppable_volumes().expect("volumes");
    assert!(leaves.iter().all(|leaf| router.can_drop(leaf.as_ref(), &own).expect("can")));

    let dropping = router.drop_all(&leaves).expect("drop");
    assert_eq!((dropping.dropped.len(), dropping.freed), (16, 1000), "nothing moved");
    assert!(kept_files(&scratch).is_empty());
    assert_eq!((count(&router.db, "offset_ranges"), count(&router.db, "shard_roots"), count(&router.db, "raw_blocks")), (0, 0, 0));
    assert!(leaves.iter().all(|leaf| !router.has(leaf.as_ref()).expect("has")));
    assert_eq!(forms(&router), [("claims".to_owned(), 1), ("unixfs".to_owned(), 1)]);
}

/// A leaf going from a kept file takes its own space and nothing else's:
/// the rest is read from where it was, the file being what it was but for
/// a hole, under a name that isn't the whole file's.
#[test]
fn a_leaf_going_leaves_a_hole_in_its_kept_file() {
    use std::os::unix::fs::MetadataExt as _;
    const LEAF: usize = 64 * 1024;
    const SIZE: u64 = 64 * 1024;
    let scratch = Scratch::new("shards-holes");
    let mut router = sharded(&scratch);
    // Each leaf its own bytes, so none's another's
    let data: Vec<u8> = (0..16u8).flat_map(|leaf| content(LEAF, leaf)).collect();
    let file = scratch.path().join("file");
    std::fs::write(&file, &data).expect("write");
    let importer = Importer { chunk_size: LEAF, ..Importer::default() };
    let root: Link = importer.add_path(&file, &mut Copying::new(&mut router), &mut |_, _| {}).expect("import").expect("root").cid.into();
    let leaves = kept_leaves(&router, &data);
    assert_eq!(leaves.len(), 16);
    let whole = std::fs::metadata(&kept_files(&scratch)[0]).expect("metadata");

    assert_eq!(router.drop_copies(leaves[3].as_ref()).expect("drop"), Some(SIZE));
    assert_eq!(kept_files(&scratch), Vec::<std::path::PathBuf>::new(), "it isn't the whole file any more, to pass for it");
    let parts = part_files(&scratch);
    let part = std::fs::metadata(&parts[0]).expect("metadata");
    assert_eq!((parts.len(), part.ino()), (1, whole.ino()), "the same file, nothing written again");
    assert!((whole.blocks() - part.blocks()) * 512 >= SIZE, "{} blocks of {}", part.blocks(), whole.blocks());
    assert_eq!(part.mode() & 0o777, 0o400);

    let reads = |router: &Catalog, gone: &[usize]| {
        for (at, leaf) in leaves.iter().enumerate() {
            assert_eq!(router.has(leaf.as_ref()).expect("has"), !gone.contains(&at), "leaf {at}");
            if !gone.contains(&at) {
                let cid = router.cid_of(leaf.as_ref()).expect("cid").expect("known");
                let block = router.get_block(&cid).expect("get").expect("here");
                assert_eq!(block.data(), &data[at * LEAF..(at + 1) * LEAF], "leaf {at}");
            }
        }
    };
    reads(&router, &[3]);
    // No block's made of the part, by a rescan either, and what it takes is known
    let name = crate::store::shards::part_of(owned(raw(&data).cid().multihash()).expect("key").as_ref()).expect("part");
    router.reindex().expect("reindex");
    reads(&router, &[3]);
    assert!(!router.keys().expect("keys").contains(&name));
    assert_eq!(count(&router.db, "shard_files"), 1);

    // More go from the part, together, first and last too
    let more: Vec<Multihash> = [0, 4, 15].iter().map(|&at| leaves[at].clone()).collect();
    assert_eq!(router.drop_all(&more).expect("drop").freed, 3 * SIZE);
    reads(&router, &[0, 3, 4, 15]);
    let left = std::fs::metadata(&parts[0]).expect("metadata");
    assert!((whole.blocks() - left.blocks()) * 512 >= 4 * SIZE);

    // Once those that went are back, it's kept whole again, the part gone
    for at in [0, 3, 4, 15] {
        router.put_block(&raw(&data[at * LEAF..(at + 1) * LEAF]), crate::cid::CidVersion::V1).expect("put");
    }
    assert_eq!(router.rehome(u64::MAX).expect("rehome").files, 1);
    assert!(part_files(&scratch).is_empty());
    assert_eq!(kept_files(&scratch), [shard_path(&scratch, &data)]);
    reads(&router, &[]);
    let mut out = Vec::new();
    crate::export::cat(&router, &root, &mut out).expect("cat");
    assert_eq!(out, data);

    // And when the last leaves of a part go, so does it
    router.drop_copies(leaves[1].as_ref()).expect("drop");
    router.drop_all(&leaves).expect("drop");
    assert!(part_files(&scratch).is_empty() && kept_files(&scratch).is_empty());
    assert_eq!((count(&router.db, "offset_ranges"), count(&router.db, "shard_files")), (0, 0));
}

/// Where files can't have holes, what's left is moved out.
#[test]
fn a_leaf_going_splits_its_kept_file() {
    let scratch = Scratch::new("shards-split");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    router.shards.as_ref().expect("shards").without_holes();
    import_copying(&mut router, &file);
    let leaves = kept_leaves(&router, &content(1000, 0));
    let (gone, rest) = leaves.split_first().expect("leaves");

    // The rest are 64 bytes but the last, and become raw blocks
    assert_eq!(router.drop_copies(gone.as_ref()).expect("drop"), Some(1000 - 936));
    assert!(kept_files(&scratch).is_empty(), "the kept file's gone");
    assert!(!router.has(gone.as_ref()).expect("has"));
    assert_eq!(forms(&router), [("claims".to_owned(), 1), ("raw".to_owned(), 15), ("unixfs".to_owned(), 1)]);
    for (leaf, start) in rest.iter().zip((64..).step_by(64)) {
        let cid = router.cid_of(leaf.as_ref()).expect("cid").expect("known");
        let block = router.get_block(&cid).expect("get").expect("still here");
        assert_eq!(block.data(), &content(1000, 0)[start..(start + 64).min(1000)]);
    }

    // And what's left survives a reopen of the shards
    router.reindex().expect("reindex");
    assert_eq!(forms(&router), [("claims".to_owned(), 1), ("raw".to_owned(), 15), ("unixfs".to_owned(), 1)]);
}

#[test]
fn collecting_a_file_takes_its_kept_file_along() {
    let scratch = Scratch::new("shards-collect");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    let root = import_copying(&mut router, &file);
    let root = owned(root.cid.multihash()).expect("root");
    assert!(router.can_collect(root.as_ref()).expect("can") && !router.referenced(root.as_ref()).expect("referenced"));
    let (dropping, children) = router.collect_all(std::slice::from_ref(&root)).expect("collect");
    assert_eq!(dropping.dropped, [root]);
    // Its leaves, and the claim saying it's the same as the whole file
    let (said, leaves): (Vec<Multihash>, Vec<Multihash>) = children.into_iter().partition(|key| router.is_claim(key.as_ref()).expect("claim"));
    assert_eq!((said.len(), leaves.len()), (1, 16));
    // The whole file's kept as the leaves' bytes, not a block of its own,
    // so with the root gone the claim has nothing left to be about
    assert!(router.can_collect(said[0].as_ref()).expect("can"));
    // Nothing references the leaves now, and they go together, moving nothing
    assert!(leaves.iter().all(|leaf| !router.referenced(leaf.as_ref()).expect("referenced")));
    let (dropping, _) = router.collect_all(&leaves).expect("collect");
    assert_eq!((dropping.dropped.len(), dropping.freed), (16, 1000));
    assert!(kept_files(&scratch).is_empty());
    assert_eq!(forms(&router), [("claims".to_owned(), 1)], "but what was said of it");
    let (dropping, _) = router.collect_all(&said).expect("collect");
    assert_eq!(dropping.dropped, said);
    assert!(forms(&router).is_empty());
    assert!(!router.is_claim(said[0].as_ref()).expect("claim"));
}

#[test]
fn leaves_of_files_imported_in_place_stay() {
    let scratch = Scratch::new("shards-drop-in-place");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = sharded(&scratch);
    import_copying(&mut router, &file);
    import_in_place(&mut router, &file);
    let leaves = kept_leaves(&router, &content(1000, 0));
    let own = router.droppable_volumes().expect("volumes");
    assert!(leaves.iter().all(|leaf| !router.can_drop(leaf.as_ref(), &own).expect("can")), "they're the user's");
    assert_eq!(router.drop_all(&leaves).expect("drop").dropped.len(), 0);
    assert_eq!(kept_files(&scratch).len(), 1);
}

//----------//
//-[ IPLD ]-//
//----------//

fn ipld_block(codec: u64, value: &crate::model::Ipld) -> Block {
    let data = match codec {
        DAG_CBOR_CODEC => crate::dagcbor::to_vec(value).expect("encode"),
        _ => crate::dagjson::to_vec(value).expect("encode"),
    };
    block(codec, &data)
}

fn sample() -> crate::model::Ipld {
    use crate::model::Ipld;
    let link = raw(b"hello");
    Ipld::Map([
        ("name".to_owned(), Ipld::String("holokeep".into())),
        ("size".to_owned(), Ipld::Integer(-(1 << 64))),
        ("ratio".to_owned(), Ipld::Float(1.0)),
        ("bytes".to_owned(), Ipld::Bytes(vec![0, 1, 2])),
        ("target".to_owned(), Ipld::Link(AnyCid::V1(link.cid().clone()))),
        ("list".to_owned(), Ipld::List(vec![Ipld::Null, Ipld::Bool(true)])),
    ].into_iter().collect())
}

#[test]
fn ipld_as_jsonb() {
    let router = router();
    for codec in [DAG_CBOR_CODEC, crate::cid::DAG_JSON_CODEC] {
        let block = ipld_block(codec, &sample());
        assert_eq!(router.put_block(&block, CidVersion::V1).expect("put"), "ipld");
        let cid = AnyCid::V1(block.cid().clone());
        assert_eq!(router.get_block(&cid).expect("get"), Some(block));
    }
    // Queryable in place
    let names: Vec<String> = router.db.conn()
        .prepare("SELECT data ->> '$.name' FROM ipld_blocks WHERE data ->> '$.ratio' = 1.0").expect("prepare")
        .query_map([], |r| r.get(0)).expect("query")
        .collect::<rusqlite::Result<_>>().expect("rows");
    assert_eq!(names, ["holokeep", "holokeep"]);
}

#[test]
fn ipld_store_declines_what_it_cant_manifest() {
    use crate::model::Ipld;
    let store = IpldStore::open(Db::memory().expect("db")).expect("store");
    // A map dag-json would read back as a link
    let slash = Ipld::Map(std::iter::once(("/".to_owned(), Ipld::String("bafy".into()))).collect());
    // Deeper than the decoder allows
    let deep = [&vec![0x81; crate::serde::MAX_DEPTH + 1][..], b"\xf6"].concat();
    for (label, block) in [
        ("slash map", ipld_block(DAG_CBOR_CODEC, &slash)),
        ("too deep", block(DAG_CBOR_CODEC, &deep)),
        // A map with its keys out of order
        ("non-canonical", block(DAG_CBOR_CODEC, b"\xa2\x61b\x01\x61a\x02")),
        ("not dag-cbor", block(DAG_CBOR_CODEC, b"\xff")),
        ("dag-json with whitespace", block(crate::cid::DAG_JSON_CODEC, b"{ }")),
        ("wrong codec", block(RAW_CODEC, &crate::dagcbor::to_vec(&sample()).expect("encode"))),
    ] {
        assert_eq!(store.put(&block).expect("put"), Put::Declined, "{label}");
    }
    assert!(store.keys().expect("keys").is_empty());
}

#[test]
fn ipld_backrefs() {
    let store = IpldStore::open(Db::memory().expect("db")).expect("store");
    let block = ipld_block(DAG_CBOR_CODEC, &sample());
    store.put(&block).expect("put");
    assert_eq!(store.backrefs(raw(b"hello").cid().multihash()).expect("backrefs"), [Multihash::from(block.cid().clone())]);
}


//------------//
//-[ Deltas ]-//
//------------//

/// A git blob of `text`, and a delta making it from `base`, as copying
/// all of `base` then adding the rest.
fn grown(base: &Block, text: &[u8]) -> (Block, Vec<u8>) {
    let block = crate::git::block(crate::git::Kind::Blob, text);
    let (_, base_text) = crate::git::parse(base.data()).expect("base");
    let header = block.data().len().saturating_sub(text.len());
    let base_header = base.data().len().saturating_sub(base_text.len());
    let mut delta = crate::delta::Writer::new(base.data().len(), block.data().len());
    delta.insert(block.data().get(..header).expect("header"));
    delta.copy(base_header, base_text.len()).expect("copy");
    delta.insert(text.get(base_text.len()..).expect("grown"));
    (block, delta.finish())
}

fn text(n: usize) -> Vec<u8> {
    (0..n).flat_map(|i| format!("line {i}\n").into_bytes()).collect()
}

fn on<'a>(base: &'a Block, delta: &'a [u8]) -> Provenance<'a> {
    Provenance::Delta { base: base.cid().multihash(), delta }
}

#[test]
fn git_objects_and_deltas_on_them_are_kept_compactly() {
    let router = router();
    let first = crate::git::block(crate::git::Kind::Blob, &text(1000));
    router.put_block(&first, CidVersion::V1).expect("put");
    let (second, delta) = grown(&first, &text(1010));
    router.put_block_from(&second, CidVersion::V1, on(&first, &delta)).expect("put");
    assert_eq!(forms(&router), [("delta".to_owned(), 2)]);
    let delta_store = DeltaStore::open(router.db().clone()).expect("store");
    assert_eq!(delta_store.counts().expect("counts"), (1, 1), "one delta on one whole");
    let second_link: Link = second.cid().clone().into();
    assert_eq!(router.get_block(&second_link).expect("get"), Some(second));

    // A delta that doesn't make the block is no delta, and isn't kept
    let (third, _) = grown(&first, &text(1020));
    router.put_block_from(&third, CidVersion::V1, on(&first, &delta)).expect("put");
    assert_eq!(delta_store.counts().expect("counts"), (1, 2));
    assert_eq!(router.get_block(&third.cid().clone().into()).expect("get"), Some(third));

    // Anything with a delta on what's here, any codec; without one, or on
    // what isn't here, elsewhere
    let other = raw(crate::git::block(crate::git::Kind::Blob, &text(1010)).data());
    let not_here = crate::git::block(crate::git::Kind::Blob, b"elsewhere");
    router.put_block_from(&other, CidVersion::V1, on(&first, &delta)).expect("put");
    router.put_block_from(&raw(b"plain"), CidVersion::V1, Provenance::Delta { base: not_here.cid().multihash(), delta: &delta }).expect("put");
    assert_eq!(forms(&router), [("delta".to_owned(), 4), ("raw".to_owned(), 1)]);
    assert_eq!(router.get_block(&other.cid().clone().into()).expect("get"), Some(other));
}

#[test]
fn a_whole_block_offered_as_a_delta_becomes_one_unless_that_loops() {
    let store = DeltaStore::open(Db::memory().expect("db")).expect("store");
    let first = crate::git::block(crate::git::Kind::Blob, &text(1000));
    let (second, delta) = grown(&first, &text(1010));
    store.put(&second).expect("put");
    store.put(&first).expect("put");
    assert_eq!(store.counts().expect("counts"), (0, 2));
    store.put_from(&second, Provenance::Delta { base: first.cid().multihash(), delta: &delta }).expect("put");
    assert_eq!(store.counts().expect("counts"), (1, 1));
    // The first on the second would loop, so it stays whole
    let back = crate::delta::Writer::new(second.data().len(), first.data().len());
    let mut back = back;
    back.copy(0, first.data().len()).expect("copy");
    store.put_from(&first, Provenance::Delta { base: second.cid().multihash(), delta: &back.finish() }).expect("put");
    assert_eq!(store.counts().expect("counts"), (1, 1));
    assert_eq!(store.get(first.cid().multihash()).expect("get").as_deref(), Some(first.data()));
    assert_eq!(store.get(second.cid().multihash()).expect("get").as_deref(), Some(second.data()));
}

#[test]
fn chains_of_deltas_stop_at_their_depth_and_outlive_their_bases() {
    let store = DeltaStore::open(Db::memory().expect("db")).expect("store");
    let mut chain = vec![crate::git::block(crate::git::Kind::Blob, &text(100))];
    store.put(&chain[0]).expect("put");
    for n in 1..=60 {
        let base = chain.last().expect("base").clone();
        let (next, delta) = grown(&base, &text(100 + n));
        store.put_from(&next, Provenance::Delta { base: base.cid().multihash(), delta: &delta }).expect("put");
        chain.push(next);
    }
    let (deltas, whole) = store.counts().expect("counts");
    assert_eq!((deltas, whole), (59, 2), "the 51st starts a chain of its own");
    let freed = store.remove(chain[0].cid().multihash()).expect("remove");
    assert!(freed.is_some());
    assert_eq!(store.counts().expect("counts"), (58, 2), "what was on it made whole");
    assert!(!store.has(chain[0].cid().multihash()).expect("has"));
    for block in chain.iter().skip(1) {
        assert_eq!(store.get(block.cid().multihash()).expect("get").as_deref(), Some(block.data()));
    }
}


/// Whether every delta row says how deep it is truly.
fn depths_true(db: &Db) -> bool {
    db.conn()
        .query_row(
            "WITH RECURSIVE chain (block, depth) AS (
                 SELECT block, 0 FROM delta_blocks WHERE base IS NULL
                 UNION ALL SELECT d.block, chain.depth + 1 FROM delta_blocks d JOIN chain ON d.base = chain.block
             )
             SELECT count(*) FROM delta_blocks d JOIN chain c ON c.block = d.block WHERE c.depth != d.depth",
            [],
            |row| row.get::<_, i64>(0),
        )
        .expect("depths")
        == 0
}

#[test]
fn versions_written_over_are_deltas_on_the_versions_after_them() {
    let router = router();
    let versions: Vec<Block> = (0..60).map(|n| raw(&text(2000 + n * 3))).collect();
    // Not without being written over
    router.put_block(&versions[0], CidVersion::V1).expect("put");
    assert_eq!(router.store_of(versions[0].cid().multihash()).expect("store").as_deref(), Some("raw"));
    let router = self::router();
    for (n, version) in versions.iter().enumerate() {
        assert_eq!(router.put_block_from(version, CidVersion::V1, Provenance::Superseded).expect("put"), "delta");
        if let Some(older) = n.checked_sub(1).and_then(|n| versions.get(n)) {
            router.revise(&older.cid().clone().into(), &version.cid().clone().into()).expect("revise");
        }
        assert!(depths_true(&router.db), "after {n}");
    }
    let rows = |sql: &str| router.db.conn().query_row(sql, [], |row| row.get::<_, i64>(0)).expect("rows");
    // The oldest fifty on the next, then the one too deep for that, whole,
    // and those after on the next, but the newest
    assert_eq!(rows("SELECT count(*) FROM delta_blocks WHERE base IS NULL"), 2);
    assert_eq!(rows("SELECT max(depth) FROM delta_blocks"), 50);
    assert!(rows("SELECT sum(length(data)) FROM delta_blocks") < 3 * i64::try_from(versions[59].data().len()).expect("len"));
    for version in &versions {
        assert_eq!(router.get_block(&version.cid().clone().into()).expect("get").as_ref().map(Block::data), Some(version.data()));
    }

    // A base let go of makes what's on it whole, and shallower what's on that
    let store = DeltaStore::open(router.db.clone()).expect("store");
    store.remove(versions[50].cid().multihash()).expect("remove");
    assert!(depths_true(&router.db));
    assert_eq!(rows("SELECT max(depth) FROM delta_blocks"), 49);
    assert_eq!(store.get(versions[0].cid().multihash()).expect("get").as_deref(), Some(versions[0].data()));
}

#[test]
fn a_delta_no_shorter_than_its_block_is_not_kept() {
    let store = DeltaStore::open(Db::memory().expect("db")).expect("store");
    let base = raw(b"a base");
    store.put_from(&base, Provenance::Superseded).expect("put");
    let target = raw(b"tiny");
    let delta = crate::delta::encode(base.data(), target.data()).expect("encode");
    assert_eq!(store.put_from(&target, on(&base, &delta)).expect("put"), Put::Declined);
    assert_eq!(store.counts().expect("counts"), (0, 1));
}

/// A git tree of these entries, each (mode, name, object).
fn git_tree(entries: &[(&str, &str, &Block)]) -> Block {
    let mut content = Vec::new();
    for (mode, name, object) in entries {
        content.extend_from_slice(format!("{mode} {name}\0").as_bytes());
        content.extend_from_slice(&crate::git::sha1_of(&object.cid().clone().into()).expect("sha1"));
    }
    crate::git::block(crate::git::Kind::Tree, &content)
}

fn git_hex(object: &Block) -> String {
    crate::git::sha1_of(&object.cid().clone().into()).expect("sha1").iter().fold(String::new(), |mut hex, byte| {
        hex.push(char::from_digit(u32::from(byte >> 4), 16).expect("digit"));
        hex.push(char::from_digit(u32::from(byte & 15), 16).expect("digit"));
        hex
    })
}

#[test]
fn git_objects_that_come_whole_become_deltas_on_their_next_versions() {
    let router = router();
    let blob = |text: &[u8]| crate::git::block(crate::git::Kind::Blob, text);
    let same = blob(b"never changes\n");
    // Each commit: (commit, [a.txt, sub/b.txt, sub, root])
    let mut commits: Vec<(Block, Vec<Block>)> = Vec::new();
    for n in 0..3_usize {
        let a = blob(&text(300 + n * 10));
        let b = blob(&text(200 + n));
        let sub = git_tree(&[("100644", "b.txt", &b)]);
        let root = git_tree(&[("100644", "a.txt", &a), ("100644", "same.txt", &same), ("40000", "sub", &sub)]);
        let parent = commits.last().map(|(commit, _)| format!("parent {}\n", git_hex(commit))).unwrap_or_default();
        let commit = crate::git::block(crate::git::Kind::Commit, format!("tree {}\n{parent}author t <t@t> 0 +0000\n\ncommit {n}\n", git_hex(&root)).as_bytes());
        commits.push((commit, vec![a, b, sub, root]));
    }
    let put = |block: &Block| router.put_block(block, CidVersion::V1).expect("put");
    put(&same);
    // Newest first, and the newest a.txt not yet
    for (n, (commit, objects)) in commits.iter().enumerate().rev() {
        put(commit);
        for (i, object) in objects.iter().enumerate() {
            if (n, i) != (2, 0) {
                put(object);
            }
        }
    }
    assert!(router.git_arriving() && !router.git_arriving(), "said once");
    let first = router.git_deltas().expect("deltas");
    assert_eq!(first.waiting, 1, "the newest commit waits on its a.txt");
    put(&commits[2].1[0]);
    let second = router.git_deltas().expect("deltas");
    assert_eq!(second.waiting, 0);
    assert_eq!(first.deltas + second.deltas, 8, "four objects of each of the older two");
    assert!(!router.git_waiting());
    let is_delta = |block: &Block| {
        router.db.conn()
            .query_row("SELECT base IS NOT NULL FROM delta_blocks d JOIN multihashes m ON m.id = d.block WHERE m.multihash = ?1", [block.cid().multihash().to_bytes()], |row| row.get::<_, bool>(0))
            .expect("row")
    };
    for (n, (_, objects)) in commits.iter().enumerate() {
        for object in objects {
            assert_eq!(is_delta(object), n < 2, "commit {n}");
            assert_eq!(router.get_block(&object.cid().clone().into()).expect("get").as_ref().map(Block::data), Some(object.data()));
        }
    }
    assert!(!is_delta(&same));
}

/// A transaction that reads, then writes, while another process has the
/// write lock for a moment: if it held a read first, `SQLite` wouldn't wait,
/// and it'd fail at once however long writers are told to wait.
#[test]
fn transactions_wait_for_a_writer_rather_than_failing_at_once() {
    let scratch = Scratch::new("write-lock");
    let path = scratch.path().join("db");
    let db = Db::open(&path).expect("open");
    db.conn().execute_batch("CREATE TABLE t (n INTEGER)").expect("table");
    let hold = |ms: u64| {
        let other = rusqlite::Connection::open(&path).expect("open");
        other.execute_batch("BEGIN IMMEDIATE").expect("lock");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            other.execute_batch("COMMIT").expect("unlock");
        })
    };
    let read_then_write = |db: &Db| -> Result<()> {
        let n: i64 = db.conn().query_row("SELECT count(*) FROM t", [], |row| row.get(0))?;
        db.conn().execute("INSERT INTO t VALUES (?1)", [n])?;
        Ok(())
    };
    let holder = hold(300);
    db.atomically(|| read_then_write(&db)).expect("atomically");
    holder.join().expect("holder");

    let mut router = Catalog::open_repo(&scratch.path().join("repo")).expect("repo");
    let holder = {
        let other = rusqlite::Connection::open(scratch.path().join("repo").join("blocks.db")).expect("open");
        other.execute_batch("BEGIN IMMEDIATE").expect("lock");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            other.execute_batch("COMMIT").expect("unlock");
        })
    };
    router.batch(|router| router.put_block(&raw(b"in a batch"), CidVersion::V1).map(|_| ())).expect("batch");
    holder.join().expect("holder");

    // What only reads doesn't wait for a writer at all, while what turns
    // out to need to write does
    let other = rusqlite::Connection::open(&path).expect("open");
    other.execute_batch("BEGIN IMMEDIATE").expect("lock");
    let quick = std::time::Instant::now();
    db.reading_first(|| Ok(db.conn().query_row("SELECT count(*) FROM t", [], |row| row.get::<_, i64>(0))?)).expect("read");
    assert!(quick.elapsed() < std::time::Duration::from_secs(5), "{:?}", quick.elapsed());
    assert!(db.conn().is_autocommit());
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("COMMIT").expect("unlock");
    });
    db.reading_first(|| read_then_write(&db)).expect("write");
    holder.join().expect("holder");
    assert!(db.conn().is_autocommit());
    let failed: Result<()> = db.reading_first(|| Err(Error::Volume("nothing to undo".to_owned())));
    assert!(failed.is_err());
    assert!(db.conn().is_autocommit());

    // Nested, and rolled back only as far as it should be
    let count = || db.conn().query_row("SELECT count(*) FROM t", [], |row| row.get::<_, i64>(0)).expect("count");
    let before = count();
    let outer = db.atomically(|| {
        read_then_write(&db)?;
        let inner: Result<()> = db.atomically(|| {
            read_then_write(&db)?;
            Err(Error::Volume("inner".to_owned()))
        });
        assert!(inner.is_err());
        Ok::<_, Error>(())
    });
    outer.expect("outer");
    assert_eq!(count(), before + 1, "the inner one undone");
    let failed: Result<()> = db.atomically(|| {
        read_then_write(&db)?;
        Err(Error::Volume("outer".to_owned()))
    });
    assert!(failed.is_err());
    assert_eq!(count(), before + 1, "the outer one undone");
    assert!(db.conn().is_autocommit(), "nothing left open");
}

/// Opening a repo that's already as it should be writes nothing, so what
/// only reads isn't held up by a writer, however long it takes.
#[test]
fn opening_a_repo_beside_a_writer_does_not_wait() {
    let scratch = Scratch::new("open-beside");
    let repo = scratch.path().join("repo");
    let mut catalog = Catalog::open_repo(&repo).expect("open");
    catalog.add_sqlite_volume("other", &scratch.path().join("other.db")).expect("volume");
    let block = raw(b"read beside a writer");
    catalog.put_block(&block, CidVersion::V1).expect("put");
    // In a shard so new it's not to be trusted, so catching up would write
    let big = raw(&vec![7_u8; 100_000]);
    assert_eq!(catalog.put_block(&big, CidVersion::V1).expect("put"), "flatfs");
    drop(catalog);
    Catalog::open_repo(&repo).expect("settle");

    let other = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
    other.execute_batch("BEGIN IMMEDIATE").expect("lock");
    let start = std::time::Instant::now();
    let catalog = Catalog::open_repo(&repo).expect("open beside a writer");
    for block in [&block, &big] {
        assert_eq!(catalog.get_block(&block.cid().clone().into()).expect("get").as_ref().map(Block::data), Some(block.data()));
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    other.execute_batch("COMMIT").expect("unlock");
    assert!(catalog.db.conn().is_autocommit(), "left nothing open");
    drop(catalog);
    Catalog::open_repo(&repo).expect("and once it's free");
}

/// Opening writes nothing that's as it should be, but still puts right
/// what isn't.
#[test]
fn opening_a_repo_puts_right_what_has_changed() {
    let scratch = Scratch::new("open-right");
    let repo = scratch.path().join("repo");
    drop(Catalog::open_repo(&repo).expect("open"));
    let db = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
    let version = |db: &rusqlite::Connection| db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0)).expect("version");
    let before = version(&db);
    drop(Catalog::open_repo(&repo).expect("open"));
    assert_eq!(version(&db), before, "the schema's left alone");

    let keys = |db: &rusqlite::Connection| db.query_row("SELECT count(*) FROM authorized", [], |row| row.get::<_, i64>(0)).expect("keys");
    let authorized = keys(&db);
    assert!(authorized > 0);
    db.execute_batch(
        "DELETE FROM authorized;
         DROP VIEW tags;
         DROP VIEW anchor_values;
         DROP VIEW anchor_values_any;
         CREATE VIEW anchor_values_any (anchor, value, prefix, claim, at) AS SELECT 1, 2, 3, 4, 5;",
    ).expect("change");
    let catalog = Catalog::open_repo(&repo).expect("open");
    assert_eq!(keys(&db), authorized, "what's authorized worked out again");
    let view = |name: &str| db.query_row("SELECT sql FROM sqlite_schema WHERE type = 'view' AND name = ?1", [name], |row| row.get::<_, String>(0)).expect("view");
    assert!(view("tags").contains("CREATE VIEW tags"));
    assert!(view("anchor_values").contains("CREATE VIEW anchor_values"));
    assert!(view("anchor_values_any").len() > 100, "what's out of date made again");
    assert!(catalog.new_anchor().is_ok());
}

/// A repo a newer build has opened isn't made over by an older one, whose
/// views would break the newer's reading them, if it's still running.
#[test]
fn a_repo_a_newer_build_opened_is_left_alone() {
    let scratch = Scratch::new("open-newer");
    let repo = scratch.path().join("repo");
    drop(Catalog::open_repo(&repo).expect("open"));
    let db = rusqlite::Connection::open(repo.join("blocks.db")).expect("db");
    let schema = |db: &rusqlite::Connection| db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).expect("version");
    assert_eq!(schema(&db), crate::store::SCHEMA, "it says what made it");
    db.pragma_update(None, "user_version", crate::store::SCHEMA + 1).expect("newer");
    let views = |db: &rusqlite::Connection| db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0)).expect("version");
    let before = views(&db);
    assert!(matches!(Catalog::open_repo(&repo), Err(crate::store::Error::Newer(n)) if n == crate::store::SCHEMA + 1));
    assert_eq!(views(&db), before, "nothing's made over");
}

//-------------//
//-[ Volumes ]-//
//-------------//

fn labels(router: &Catalog) -> Vec<volume::Label> {
    router.volumes.iter().map(Volume::label).collect()
}

#[test]
fn volumes_keep_their_labels() {
    let scratch = Scratch::new("volumes-labels");
    let first = labels(&Catalog::open_repo(scratch.path()).expect("open"));
    assert_eq!(first.len(), 2);
    assert_ne!(first.first(), first.get(1));
    assert!(scratch.path().join("shards").join("VOLUME").exists());
    assert_eq!(labels(&Catalog::open_repo(scratch.path()).expect("reopen")), first);

    // A label is the volume's, wherever it's opened from
    let shards = ShardStore::open(Db::memory().expect("db"), &scratch.path().join("shards")).expect("shards");
    assert_eq!(shards.label(), *first.get(1).expect("shards"));
}

#[test]
fn any_copy_serves_a_block() {
    let scratch = Scratch::new("volumes-copies");
    let router = sharded(&scratch);
    let large = raw(&content(101, 0));
    router.put_block(&large, CidVersion::V1).expect("put");
    // A second copy, in the database's raw store
    let db = router.volumes.first().expect("db");
    db.form("raw").expect("raw").put(&large).expect("copy");
    router.reindex().expect("reindex");
    assert_eq!(router.placements(large.cid().multihash()).expect("placements").len(), 2);

    // One copy lost, the other serves it
    std::fs::remove_file(shard_path(&scratch, &content(101, 0))).expect("lose");
    let cid = AnyCid::V1(large.cid().clone());
    assert_eq!(router.get_block(&cid).expect("get"), Some(large));
}

#[test]
fn blocks_on_detached_volumes_are_known() {
    let scratch = Scratch::new("volumes-detached");
    let db = Db::open(&scratch.path().join("blocks.db")).expect("db");
    let (large, parent) = {
        let mut shards = ShardStore::open(db.clone(), &scratch.path().join("shards")).expect("shards");
        shards.threshold = Some(100);
        let router = Catalog::with_shards(db.clone(), Some(shards)).expect("router");
        let large = raw(&content(101, 0));
        let parent = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::Link(link(&large)));
        router.put_block(&large, CidVersion::V1).expect("put");
        router.put_block(&parent, CidVersion::V1).expect("put");
        (large, parent)
    };

    // Without the shards, the block is still in the repo, and linked to,
    // and a reindex doesn't forget it
    let router = Catalog::standard(db).expect("router");
    router.reindex().expect("reindex");
    let key = large.cid().multihash();
    assert!(router.has(key).expect("has"));
    assert_eq!(router.backrefs(key).expect("backrefs"), [mh(&parent)]);
    assert!(matches!(router.get(key), Err(Error::Unattached(_))));
    assert_eq!(router.stats().expect("stats"), [
        ("db".to_owned(), "ipld".to_owned(), 1),
        ("shards".to_owned(), "flatfs".to_owned(), 1),
    ]);
}

#[test]
fn volumes_are_attached_where_they_were_seen() {
    let scratch = Scratch::new("volumes-attach");
    let (repo, backup) = (scratch.path().join("repo"), scratch.path().join("backup"));
    let block = raw(b"kept twice");
    {
        let mut router = Catalog::open_repo(&repo).expect("open");
        router.add_volume("backup", &backup).expect("add");
        router.put_block(&block, CidVersion::V1).expect("put");
        // Another node's copy there is caught up with
        let mut other = ShardStore::open(Db::memory().expect("db"), &backup).expect("other");
        other.threshold = None;
        other.put(&block).expect("copy");
        assert_eq!(router.catch_up().expect("catch up"), (1, 0));
    }
    let attached = |router: &Catalog| -> Vec<(String, bool)> {
        router.volume_list().expect("list").into_iter().map(|v| (v.name, v.attached)).collect()
    };
    let router = Catalog::open_repo(&repo).expect("reopen");
    assert_eq!(attached(&router), [("db".to_owned(), true), ("shards".to_owned(), true), ("backup".to_owned(), true)]);
    assert_eq!(router.placements(block.cid().multihash()).expect("placements").len(), 2);
    drop(router);

    // Gone, or something else in its place, it's known but not attached
    std::fs::rename(&backup, scratch.path().join("elsewhere")).expect("unmount");
    let router = Catalog::open_repo(&repo).expect("reopen");
    assert_eq!(attached(&router).last(), Some(&("backup".to_owned(), false)));
    assert_eq!(router.placements(block.cid().multihash()).expect("placements").len(), 1);
    drop(router);
    ShardStore::open(Db::memory().expect("db"), &backup).expect("impostor");
    let router = Catalog::open_repo(&repo).expect("reopen");
    assert_eq!(attached(&router).last(), Some(&("backup".to_owned(), false)));
}

#[test]
fn volumes_on_one_disk_risk_it_together() {
    let scratch = Scratch::new("volumes-domains");
    let mut router = router();
    assert!(router.add_volume("a", &scratch.path().join("a")).expect("add").is_empty());
    // The database is in memory, so on no disk; both directories are on
    // the scratch directory's
    let shared = router.add_volume("b", &scratch.path().join("b")).expect("add");
    assert_eq!(shared.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["a"]);
    assert_eq!(shared.first().map(|(_, risks)| risks.clone()), Some(volume::risks_of(scratch.path())));
    assert!(router.add_volume("a", &scratch.path().join("c")).is_err());
    assert!(router.add_volume("again", &scratch.path().join("a")).is_err());
}

/// Counts the batches it's asked to put, taking nothing.
struct Batches(std::cell::Cell<usize>);
impl BlockStore for Batches {
    fn put(&self, _: &Block) -> Result<Put> { Ok(Put::Declined) }
    fn put_many(&self, blocks: &[&Block]) -> Vec<Result<Put>> {
        self.0.set(self.0.get().saturating_add(1));
        blocks.iter().map(|_| Ok(Put::Declined)).collect()
    }
}

#[test]
fn a_store_shared_by_rc_puts_its_own_batches() {
    // A flatfs volume holds its store in an Rc, which once put a batch
    // a block at a time, never reaching the store's own
    let store = Rc::new(Batches(std::cell::Cell::new(0)));
    let block = raw(b"one");
    assert_eq!(store.put_many(&[&block, &block]).len(), 2);
    assert_eq!(store.0.get(), 1);
}

#[test]
fn a_flatfs_store_writes_several_blocks_at_once() {
    let scratch = Scratch::new("volumes-put-many");
    let mut shards = ShardStore::open(Db::memory().expect("db"), &scratch.path().join("shards")).expect("shards");
    shards.threshold = Some(4);
    let blocks: Vec<Block> = (0..40_u32).map(|i| raw(format!("block {i}").as_bytes())).collect();
    let (held, tiny) = (blocks.first().expect("first"), raw(b"tiny"));
    shards.put(held).expect("put");
    // One there already, one twice, one too small for it
    let mut putting: Vec<&Block> = blocks.iter().collect();
    putting.extend([blocks.get(1).expect("second"), &tiny]);
    let puts: Vec<Put> = shards.put_many(&putting).into_iter().collect::<Result<_>>().expect("puts");
    assert_eq!(puts.len(), putting.len());
    assert_eq!(puts.last(), Some(&Put::Declined));
    assert!(puts.iter().rev().skip(1).all(|put| *put == Put::Stored));
    for block in &blocks {
        assert_eq!(shards.get(block.cid().multihash()).expect("get").as_deref(), Some(block.data()), "{}", block.cid());
        assert!(shards.stamp_of(block.cid().multihash()).exists());
    }
    assert!(!shards.has(tiny.cid().multihash()).expect("has"));
    // Nothing's left of the files they were written to first
    let left = blocks.iter().filter_map(|block| shards.path(block.cid().multihash()).parent().map(std::path::Path::to_owned))
        .flat_map(|shard| std::fs::read_dir(shard).expect("shard").map(|entry| entry.expect("entry").file_name()))
        .filter(|name| !name.to_string_lossy().ends_with(".data")).count();
    assert_eq!(left, 0);

    // A copy to a volume puts them in batches, and records each
    let (shared, mut a, mut b) = (scratch.path().join("shared"), router(), router());
    a.add_volume("shared", &shared).expect("add");
    for block in &blocks {
        a.put_block(block, CidVersion::V1).expect("put");
    }
    assert_eq!(a.copy_to("shared", &[]).expect("copy").copied, blocks.len());
    assert_eq!(a.copy_to("shared", &[]).expect("copy again").copied, 0);
    b.add_volume("shared", &shared).expect("add");
    assert!(blocks.iter().all(|block| b.has(block.cid().multihash()).expect("has")));
}

#[test]
fn shared_volumes_are_caught_up_with() {
    let scratch = Scratch::new("volumes-shared");
    let shared = scratch.path().join("shared");
    let (mut a, mut b) = (router(), router());
    a.add_volume("shared", &shared).expect("add");
    let (one, two) = (raw(b"one"), raw(b"two"));
    a.put_block(&one, CidVersion::V1).expect("put");
    a.copy_to("shared", &[]).expect("copy");

    // Another node opening it learns what's there, and that another node
    // writes there, so its copies aren't its own to let go of
    b.add_volume("shared", &shared).expect("add");
    assert!(b.has(one.cid().multihash()).expect("has"));
    let label = |catalog: &Catalog| catalog.volume_list().expect("volumes").into_iter().find(|volume| volume.name == "shared").map(|volume| volume.label).expect("shared");
    a.load_volumes(&Capacities { own: None, volumes: [("shared".to_owned(), crate::config::Capacity::Bytes(1000))].into() });
    b.load_volumes(&Capacities { own: None, volumes: [("shared".to_owned(), crate::config::Capacity::Bytes(1000))].into() });
    assert!(a.own_labels().expect("labels").contains(&label(&a)), "what it wrote itself");
    assert!(!b.own_labels().expect("labels").contains(&label(&b)));
    assert_eq!(b.get(one.cid().multihash()).expect("get").as_deref(), Some(&b"one"[..]));

    // And what's added and removed since
    a.put_block(&two, CidVersion::V1).expect("put");
    a.copy_to("shared", &[]).expect("copy");
    let shards = ShardStore::open(Db::memory().expect("db"), &shared).expect("shards");
    std::fs::remove_file(shards.path(one.cid().multihash())).expect("remove");
    assert_eq!(b.catch_up().expect("catch up"), (1, 1));
    assert!(b.has(two.cid().multihash()).expect("has"));
    assert!(!b.has(one.cid().multihash()).expect("has"));
    assert_eq!(b.catch_up().expect("catch up"), (0, 0));
}

/// What another node writes to a shared volume is caught up with by the
/// node's own thread, not by every catalog opened: the standing jobs'
/// thread opened one every 2 s, each a look at every shard, which through
/// rclone on miny was 2.6 s and a quarter of the processor.
#[test]
fn a_shared_volume_is_caught_up_with_by_the_nodes_thread_alone() {
    let scratch = Scratch::new("volumes-catching-up");
    let (repo, shared) = (scratch.path().join("repo"), scratch.path().join("shared"));
    Catalog::open_repo(&repo).expect("open").add_volume("shared", &shared).expect("add");
    let mut other = router();
    other.add_volume("shared", &shared).expect("add");
    let theirs = raw(b"written by another node");
    other.put_block(&theirs, CidVersion::V1).expect("put");
    other.copy_to("shared", &[]).expect("copy");
    let has = || Catalog::open_repo_as_is(&repo).expect("open").has(theirs.cid().multihash()).expect("has");
    assert!(!has(), "not by opening");
    // Nor by a command's opening, while a node's thread holds the lock
    let held = std::fs::File::create(repo.join("catching-up")).expect("lock file");
    held.lock().expect("lock");
    assert!(!Catalog::open_repo(&repo).expect("open").has(theirs.cid().multihash()).expect("has"), "left to the node's thread");
    drop(held);

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    super::catching_up::run(repo.clone(), std::sync::Arc::clone(&stop));
    let started = std::time::Instant::now();
    while !has() && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(has(), "by the node's thread");
    assert!(super::catching_up::held(&repo), "which holds the lock");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let stopped = std::time::Instant::now();
    while super::catching_up::held(&repo) && stopped.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // With no node's thread, a command's opening catches up for itself
    let later = raw(b"written later by another node");
    other.put_block(&later, CidVersion::V1).expect("put");
    other.copy_to("shared", &[]).expect("copy");
    assert!(Catalog::open_repo(&repo).expect("open").has(later.cid().multihash()).expect("has"), "by a command, with no node");
    // However slow catching up is, it's a tenth of the time at most
    assert_eq!(super::catching_up::wait_after(std::time::Duration::from_secs(3)), std::time::Duration::from_secs(27));
    assert_eq!(super::catching_up::wait_after(std::time::Duration::ZERO), std::time::Duration::from_secs(2));
}

/// A volume whose label can't be read, as through a mount whose rclone
/// has died ("Transport endpoint is not connected"), is left unattached
/// as one that's gone is: it once kept the repo from opening at all, so
/// miny's node stopped and couldn't start again till the mount was let go.
#[test]
fn a_volume_that_cant_be_read_leaves_the_repo_opening_without_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("volumes-unreadable");
    let (repo, drive) = (scratch.path().join("repo"), scratch.path().join("drive"));
    Catalog::open_repo(&repo).expect("open").add_volume("drive", &drive).expect("add");
    let label = drive.join("VOLUME");
    std::fs::set_permissions(&label, std::fs::Permissions::from_mode(0o000)).expect("unreadable");
    let opened = Catalog::open_repo(&repo);
    std::fs::set_permissions(&label, std::fs::Permissions::from_mode(0o644)).expect("readable");
    let attached: Vec<(String, bool)> = opened.expect("opens").volume_list().expect("list").into_iter().map(|v| (v.name, v.attached)).collect();
    assert!(attached.contains(&("drive".to_owned(), false)), "{attached:?}");
    assert!(Catalog::open_repo(&repo).expect("open").volume_list().expect("list").iter().any(|v| v.name == "drive" && v.attached), "attached once it reads");
}

#[test]
fn claims_found_on_a_shared_volume_are_read_as_claims() {
    let scratch = Scratch::new("volumes-shared-claims");
    let shared = scratch.path().join("shared");
    let (mut a, mut b) = (router(), router());
    a.add_volume("shared", &shared).expect("add");
    let (one, two) = (raw(b"one"), raw(b"two"));
    let keep = |blocks: &[&Block]| Claim::Keep(crate::claim::Keep::new(blocks.iter().map(|block| Link::from(block.cid().clone()))).expect("keep")).block();
    let both = keep(&[&one, &two]);
    a.put_block(&one, CidVersion::V1).expect("put");
    a.put_block(&both, CidVersion::V1).expect("put");
    a.copy_to("shared", &[]).expect("copy");
    assert!(a.claims().expect("claims").has(both.cid().multihash()).expect("has"));

    // Another node opening it reads the claim there as one, not just bytes
    b.add_volume("shared", &shared).expect("add");
    let claims = b.claims().expect("claims");
    assert!(claims.has(both.cid().multihash()).expect("has"));
    assert_eq!(claims.keeps().expect("keeps").len(), 2);

    // As it does one written there since
    let more = keep(&[&two, &raw(b"three")]);
    a.put_block(&more, CidVersion::V1).expect("put");
    a.copy_to("shared", &[]).expect("copy");
    b.catch_up().expect("catch up");
    assert!(b.claims().expect("claims").has(more.cid().multihash()).expect("has"));

    // And one sent to it that it held only as bytes there, as one found
    // by a build from before claims were read where they're found
    let late = keep(&[&one, &raw(b"four")]);
    a.put_block(&late, CidVersion::V1).expect("put");
    a.copy_to("shared", &[]).expect("copy");
    b.catch_up().expect("catch up");
    let sql = "DELETE FROM claims WHERE claim = (SELECT id FROM multihashes WHERE multihash = ?1)";
    b.db().conn().execute(sql, [late.cid().multihash().to_bytes()]).expect("forget");
    assert!(!b.claims().expect("claims").has(late.cid().multihash()).expect("has"));
    assert!(b.has(late.cid().multihash()).expect("has"), "still held, as bytes on the volume");
    b.put_block(&late, CidVersion::V1).expect("put");
    assert!(b.claims().expect("claims").has(late.cid().multihash()).expect("has"));
}

#[test]
fn unreadable_blocks_are_short() {
    let scratch = Scratch::new("volumes-unreadable");
    let file = scratch.path().join("file");
    std::fs::write(&file, content(1000, 0)).expect("write");
    let mut router = router();
    router.add_volume("backup", &scratch.path().join("backup")).expect("add");
    import_in_place(&mut router, &file);
    std::fs::write(&file, content(1000, 1)).expect("change");
    // The node is copied; the leaves, whose file changed, can't be
    let report = router.copy_to("backup", &[]).expect("copy");
    assert_eq!((report.copied, report.unreadable.len()), (1, 16));
}

/// Set every shard directory's mtime, as if it was last written then, and
/// every shard's stamp's, as if last rewritten `stamped`.
fn backdate(dir: &std::path::Path, when: std::time::SystemTime, stamped: std::time::SystemTime) {
    for entry in std::fs::read_dir(dir).expect("dir") {
        let path = entry.expect("entry").path();
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if path.is_dir() && !name.starts_with('.') {
            backdate(&path, when, stamped);
            std::fs::File::open(&path).expect("shard").set_modified(when).expect("backdate");
        } else if path.extension().is_some_and(|extension| extension == "stamp") {
            std::fs::File::options().write(true).open(&path).expect("stamp").set_modified(stamped).expect("backdate");
        }
    }
}

#[test]
fn only_changed_shards_are_listed_again() {
    let scratch = Scratch::new("volumes-mtimes");
    let shared = scratch.path().join("shared");
    let mut router = router();
    router.add_volume("shared", &shared).expect("add");
    let mut other = ShardStore::open(Db::memory().expect("db"), &shared).expect("other");
    other.threshold = None;
    let one = raw(b"one");
    // Another block in the same shard
    let shard_of = |block: &Block| other.path(block.cid().multihash()).parent().map(std::path::Path::to_owned);
    let mut neighbours = (0..u32::MAX).map(|i| raw(&i.to_le_bytes())).filter(|block| shard_of(block) == shard_of(&one));
    let (two, three) = (neighbours.next().expect("a neighbour"), neighbours.next().expect("another"));
    other.put(&one).expect("put");
    let then = std::time::SystemTime::now() - std::time::Duration::from_mins(1);
    let later = |secs| then + std::time::Duration::from_secs(secs);
    backdate(other.dir(), then, then);
    assert_eq!(router.catch_up().expect("catch up"), (1, 0));

    // A blob slipped in without its shard's mtime or stamp changing isn't
    // seen, which shows unchanged shards aren't listed...
    other.put(&two).expect("put");
    backdate(other.dir(), then, then);
    assert_eq!(router.catch_up().expect("catch up"), (0, 0));
    // ...and once its shard's mtime is anything else, it is
    backdate(other.dir(), later(1), then);
    assert_eq!(router.catch_up().expect("catch up"), (1, 0));
    assert!(router.has(two.cid().multihash()).expect("has"));

    // Where a directory's mtime doesn't change as files come and go, as on
    // Google Drive through rclone, by its stamp
    other.put(&three).expect("put");
    backdate(other.dir(), later(1), later(2));
    assert_eq!(router.catch_up().expect("catch up"), (1, 0));
    assert!(router.has(three.cid().multihash()).expect("has"));
}

#[test]
fn risks_are_found() {
    let scratch = Scratch::new("volumes-disks");
    let here = volume::risks_of(scratch.path());
    assert!(!here.is_empty());
    // Wherever in a filesystem, the same; and a filesystem with no disk is
    // named by its mount
    assert_eq!(volume::risks_of(&scratch.path().join("..")), here);
    if std::path::Path::new("/proc/self/mountinfo").exists() {
        assert_eq!(volume::risks_of(std::path::Path::new("/proc")), ["proc:proc"]);
    }
}

#[test]
fn tolerance_is_failures_to_lose_every_copy() {
    let copies = |sets: &[&[&str]]| -> Vec<Vec<String>> {
        sets.iter().map(|set| set.iter().map(|&risk| risk.to_owned()).collect()).collect()
    };
    let tolerance = |sets: &[&[&str]]| volume::tolerance(&copies(sets), 5);
    assert_eq!(tolerance(&[]), 0);
    assert_eq!(tolerance(&[&["a"]]), 1);
    assert_eq!(tolerance(&[&["a"], &["b"]]), 2);
    // Two volumes on one disk, or in one house
    assert_eq!(tolerance(&[&["a", "nvme"], &["b", "nvme"]]), 1);
    assert_eq!(tolerance(&[&["a", "nvme", "home"], &["b", "usb", "home"], &["c", "cloud"]]), 2);
    assert_eq!(volume::tolerance(&copies(&[&["a"], &["b"], &["c"]]), 2), 2, "counted only so far");
}

#[test]
fn said_risks_count() {
    let scratch = Scratch::new("volumes-said");
    let mut router = router();
    router.add_volume("a", &scratch.path().join("a")).expect("add");
    router.add_risk("db", "home").expect("risk");
    router.add_risk("a", "home").expect("risk");

    // Said risks can be unsaid; found ones can't
    let found = volume::risks_of(scratch.path());
    let disk = found.first().expect("a risk");
    assert!(router.remove_risk("a", disk).is_err());
    assert!(router.remove_risk("a", "office").is_err());
    router.remove_risk("a", "home").expect("unsay");
    let list = router.risk_list().expect("list");
    assert!(list.contains(&("db".to_owned(), "home".to_owned(), false)));
    assert!(list.contains(&("a".to_owned(), disk.clone(), true)));
    assert!(!list.contains(&("a".to_owned(), "home".to_owned(), false)));
}

fn with_sqlite(scratch: &Scratch, file: &str) -> Catalog {
    let mut router = router();
    router.add_sqlite_volume("shared", &scratch.path().join(file)).expect("add");
    router
}

/// Which volumes and forms a block is in, by name.
fn placed(router: &Catalog, block: &Block) -> Vec<(String, String)> {
    router.placements(block.cid().multihash()).expect("placements").into_iter()
        .map(|(v, form)| (router.volumes.get(v).expect("volume").name.clone(), form))
        .collect()
}

fn pair(volume: &str, form: &str) -> (String, String) {
    (volume.to_owned(), form.to_owned())
}

/// A dissolved claim copied to a volume takes its signature, or it says
/// nothing when that's all there is of it.
#[test]
fn a_dissolved_claim_copied_takes_its_signature() {
    let scratch = Scratch::new("volumes-signed");
    let a = with_sqlite(&scratch, "shared.db");
    let key = crate::keys::Key::generate().expect("key");
    let leaf = raw(b"leaf");
    a.put_block(&leaf, CidVersion::V1).expect("put");
    let claim = Claim::Keep(crate::claim::Keep::new([link(&leaf)]).expect("keep"));
    a.put_block(&claim.block(), CidVersion::V1).expect("put");
    let sign = a.sign_with(&key, [claim.cid()]).expect("sign").expect("a sign");
    a.copy_to("shared", &[link(&leaf)]).expect("copy");
    let shared = rusqlite::Connection::open(scratch.path().join("shared.db")).expect("db");
    let signs: i64 = shared.query_row("SELECT count(*) FROM claims WHERE kind = 'sign'", [], |row| row.get(0)).expect("signs");
    assert_eq!(signs, 1, "{sign} left behind");
}

/// Every file in a flatfs directory's shards under `within`, by path.
fn filed_in(dir: &Path, within: &str) -> Vec<std::path::PathBuf> {
    let top = dir.join(within);
    files_under(&top).into_iter().filter(|file| file.parent() != Some(top.as_path())).collect()
}

/// A dissolved claim copied to a flatfs volume is filed in `.identity`,
/// named by the SHA-256 of its bytes, so its name fits wherever any
/// block's does, as its own CID, some 180 characters, doesn't under
/// rclone's encrypted names. Another catalog opening the volume reads it
/// as that claim, by its own CID. One filed by its own CID, as before
/// 0.22.14, is moved there.
#[test]
fn a_dissolved_claim_on_a_flatfs_volume_is_filed_by_its_hash() {
    let scratch = Scratch::new("volumes-identity");
    let shared = scratch.path().join("shared");
    let (mut a, mut b, mut c) = (router(), router(), router());
    // Made before 0.24, so laid out flat, as one with files filed as
    // before 0.22.14 is
    std::fs::create_dir_all(&shared).expect("mkdir");
    std::fs::write(shared.join("SHARDING"), "/repo/flatfs/shard/v1/next-to-last/2\n").expect("sharding");
    a.add_volume("shared", &shared).expect("add");
    let leaf = raw(b"leaf");
    a.put_block(&leaf, CidVersion::V1).expect("put");
    let claim = Claim::Keep(crate::claim::Keep::new([link(&leaf)]).expect("keep")).block();
    assert_eq!(claim.cid().hashcode(), crate::block::IDENTITY, "dissolved");
    a.put_block(&claim, CidVersion::V1).expect("put");
    a.copy_to("shared", &[link(&leaf)]).expect("copy");
    let filed = filed_in(&shared, ".identity");
    let [file] = filed.as_slice() else { panic!("one claim filed: {filed:?}") };
    assert!(file.file_name().is_some_and(|name| name.len() < 64), "{file:?}");
    assert_eq!(filed_in(&shared, "").len(), 1, "the leaf alone where blocks are");

    // Dissolved, it's found by what it says, not by its CID
    b.add_volume("shared", &shared).expect("add");
    assert_eq!(b.claims().expect("claims").keeps().expect("keeps").len(), 1);

    // As before 0.22.14
    let old = multibase::Base::Base32Upper.encode(claim.cid().multihash().to_bytes());
    let old_home = old.get(old.len().saturating_sub(3)..old.len().saturating_sub(1)).expect("shard");
    let before = shared.join(old_home).join(format!("{old}.data"));
    std::fs::create_dir_all(before.parent().expect("shard")).expect("mkdir");
    std::fs::rename(file, &before).expect("as before");
    c.add_volume("shared", &shared).expect("add");
    assert_eq!(c.claims().expect("claims").keeps().expect("keeps").len(), 1);
    assert!(!before.exists() && file.exists(), "moved");
}

/// Listed again, a dissolved claim already known by its name isn't read
/// again to be told: on a remote, each read is a download, and a node
/// starting once read 936 of them, one at a time, answering nothing.
#[test]
fn a_dissolved_claim_known_by_its_name_isnt_read_again() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("volumes-identity-known");
    let dir = scratch.path().join("shared");
    let mut a = ShardStore::open(Db::memory().expect("db"), &dir).expect("shards");
    // As a volume of its own, it takes whatever it's given
    a.threshold = None;
    let leaf = raw(b"leaf");
    let claim = Claim::Keep(crate::claim::Keep::new([link(&leaf)]).expect("keep")).block();
    assert_eq!(claim.cid().hashcode(), crate::block::IDENTITY, "dissolved");
    assert!(matches!(a.put(&claim).expect("put"), Put::Stored));
    // Another machine sharing the volume reads it once, to learn what it is
    let b = ShardStore::open(Db::memory().expect("db"), &dir).expect("shards");
    b.catch_up(&mut |_| Ok(())).expect("catch up");
    assert!(b.has(claim.cid().multihash()).expect("has"));
    // Unreadable now, and its shard too recent to trust, so listed again
    let filed = filed_in(&dir, ".identity");
    let [file] = filed.as_slice() else { panic!("one claim filed: {filed:?}") };
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let mut removed = Vec::new();
    let again = b.catch_up(&mut |changes| {
        removed.extend(changes.removed);
        Ok(())
    });
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    again.expect("catch up");
    assert_eq!(removed, Vec::<Multihash>::new(), "known by its name, not read");
}

#[test]
fn database_volumes_are_caught_up_with_by_generation() {
    let scratch = Scratch::new("volumes-generations");
    let (a, mut b) = (with_sqlite(&scratch, "shared.db"), router());
    let (leaf, other) = (raw(b"leaf"), raw(b"other"));
    let parent = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::Link(link(&leaf)));
    // Kept as raw bytes, so only the codec it was put with says it links
    let json = block(crate::cid::DAG_JSON_CODEC, format!(r#"[{{"/":"{}"}}]"#, leaf.cid()).as_bytes());
    for block in [&leaf, &parent, &json, &other] {
        a.put_block(block, CidVersion::V1).expect("put");
    }
    assert_eq!(a.copy_to("shared", &[link(&parent)]).expect("copy").copied, 2);
    assert_eq!(a.copy_to("shared", &[]).expect("copy").copied, 2);
    assert_eq!(a.copy_to("shared", &[]).expect("copy").copied, 0);

    // Another node opening it learns what's there, and what links to what
    b.add_sqlite_volume("shared", &scratch.path().join("shared.db")).expect("add");
    assert!(b.has(leaf.cid().multihash()).expect("has"));
    assert_eq!(sorted(b.backrefs(leaf.cid().multihash()).expect("backrefs")), sorted(vec![mh(&parent), mh(&json)]));
    // Structure is kept in the catalog too; bulk isn't
    assert_eq!(placed(&b, &parent), [pair("db", "ipld"), pair("shared", "ipld")]);
    assert_eq!(placed(&b, &leaf), [pair("shared", "raw")]);
    assert_eq!(b.catch_up().expect("catch up"), (0, 0));

    // What's added since, and what's removed, however it was
    let late = raw(b"late");
    a.put_block(&late, CidVersion::V1).expect("put");
    assert_eq!(a.copy_to("shared", &[link(&late)]).expect("copy").copied, 1);
    let shared = a.volumes.last().and_then(Volume::db).expect("shared");
    let id = shared.lookup(other.cid().multihash()).expect("lookup").expect("id");
    shared.conn().execute("DELETE FROM raw_blocks WHERE block = ?1", [id]).expect("remove");
    assert_eq!(b.catch_up().expect("catch up"), (1, 1));
    assert!(b.has(late.cid().multihash()).expect("has"));
    assert!(!b.has(other.cid().multihash()).expect("has"));
    assert_eq!(b.catch_up().expect("catch up"), (0, 0));

    // A reindex starts from the generation it saw
    b.reindex().expect("reindex");
    assert_eq!(b.catch_up().expect("catch up"), (0, 0));
}

#[test]
fn database_volumes_are_attached_where_they_were_seen() {
    let scratch = Scratch::new("volumes-attach-db");
    let (repo, usb) = (scratch.path().join("repo"), scratch.path().join("usb.db"));
    let block = raw(b"carried");
    {
        let mut router = Catalog::open_repo(&repo).expect("open");
        router.add_sqlite_volume("usb", &usb).expect("add");
        router.put_block(&block, CidVersion::V1).expect("put");
        assert_eq!(router.copy_to("usb", &[link(&block)]).expect("copy").copied, 1);
    }
    let router = Catalog::open_repo(&repo).expect("reopen");
    assert_eq!(placed(&router, &block), [pair("db", "raw"), pair("usb", "raw")]);
    drop(router);

    // Gone, or another database in its place, it's known but not attached
    std::fs::rename(&usb, scratch.path().join("elsewhere.db")).expect("unplug");
    let router = Catalog::open_repo(&repo).expect("reopen");
    assert_eq!(placed(&router, &block), [pair("db", "raw")]);
    drop(router);
    with_sqlite(&scratch, "usb.db");
    let router = Catalog::open_repo(&repo).expect("reopen");
    assert_eq!(placed(&router, &block), [pair("db", "raw")]);
    assert!(router.copy_to("usb", &[]).is_err());
}

#[test]
fn tags_go_where_what_they_tag_does() {
    let scratch = Scratch::new("volumes-tags");
    let (a, mut b) = (with_sqlite(&scratch, "shared.db"), router());
    let (leaf, elsewhere) = (raw(b"leaf"), raw(b"elsewhere"));
    let parent = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::Link(link(&leaf)));
    for block in [&leaf, &parent, &elsewhere] {
        a.put_block(block, CidVersion::V1).expect("put");
    }
    // A dissolved tag on the leaf, and a precipitated claim tagging it and
    // something not under the root
    a.tag(&link(&leaf), &tag("music")).expect("tag");
    let pair = Claim::Group(Group::new([link(&leaf), link(&elsewhere)], tag("pair")).expect("group"));
    a.put_block(&pair.block(), CidVersion::V1).expect("put");
    let report = a.copy_to("shared", &[link(&parent)]).expect("copy");
    assert_eq!((report.copied, report.claims), (3, 1));
    assert!(!a.placements(elsewhere.cid().multihash()).expect("placements").iter().any(|&(v, _)| v == a.volumes.len() - 1));

    b.add_sqlite_volume("shared", &scratch.path().join("shared.db")).expect("add");
    let claims = b.claims().expect("claims");
    assert_eq!(claims.tags(leaf.cid().multihash()).expect("tags"), [tag("pair"), tag("music")]);

    // Untagging follows them too, dissolved and precipitated
    a.untag(&link(&leaf), &tag("music")).expect("untag");
    a.untag(&link(&leaf), &tag("pair")).expect("untag");
    let report = a.copy_to("shared", &[link(&parent)]).expect("copy");
    assert!(report.claims >= 1, "the tombs: {report:?}");
    b.catch_up().expect("catch up");
    assert_eq!(b.claims().expect("claims").tags(leaf.cid().multihash()).expect("tags"), Vec::<crate::model::Link>::new());
    assert_eq!(b.catch_up().expect("catch up"), (0, 0));
}

/// A catalog whose user is `root`, signing as a device `root` certified.
fn signed_router(root: &crate::keys::Key) -> (Catalog, crate::keys::Key) {
    let mut router = router();
    let device = crate::keys::Key::generate().expect("key");
    router.set_user(&root.id()).expect("user");
    router.certify(root, &device.id()).expect("certify");
    router.set_signer(device.clone()).expect("signer");
    (router, device)
}

/// Sign a claim with a key, as another device would.
fn sign(router: &Catalog, key: &crate::keys::Key, claim: &crate::model::Link) {
    let sign = Claim::Sign(crate::claim::Sign::new(key, [claim.clone()], None, 1).expect("sign"));
    router.put_block(&sign.block(), CidVersion::V1).expect("put");
}

#[test]
fn a_repo_has_no_user_until_it_founds_one_with_a_sealed_root() {
    use crate::keys::Cost;
    let scratch = Scratch::new("found-user");
    let block = raw(b"kept");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let device = repo.signer().expect("signer").id();
    assert!(repo.user().expect("user").is_none());
    assert!(repo.root(b"anything").is_err());
    let keep = repo.keep(&link(&block)).expect("keep");
    let claims = repo.claims().expect("claims");
    assert!(claims.signed_by(&keep, &device).expect("signed"));
    assert!(claims.kept(block.cid().multihash()).expect("kept"), "no user, so taken at its word");

    let root = repo.found_user(b"correct horse", Cost::NONE).expect("found").0;
    assert_eq!(repo.user().expect("user"), Some(repo.first().expect("first").expect("a first event").name()));
    assert_eq!(repo.devices().expect("devices"), [(device.clone(), true)]);
    assert!(claims.kept(block.cid().multihash()).expect("kept"), "signed by a device the user certified");
    // The root is kept sealed, and only sealed
    let [(seal, _)] = <[_; 1]>::try_from(repo.seals().expect("seals")).expect("one seal");
    assert!(claims.kept(seal.multihash()).expect("kept"));
    assert_eq!(repo.root(b"correct horse").expect("root").id(), root.id());
    assert!(repo.root(b"battery staple").is_err());
    assert!(repo.found_user(b"again", Cost::NONE).is_err());
    assert!(!scratch.path().join(crate::keys::USER_KEY).exists());
    drop(repo);
    // The same user, and the same device, next time
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    assert_eq!(repo.signer().expect("signer").id(), device);
    assert_eq!(repo.user().expect("user"), Some(repo.speaks_for(&root).expect("user")));
    assert_eq!(repo.root(b"correct horse").expect("root").id(), root.id());
}

/// A new passphrase seals the root again and retires the seal before:
/// the old passphrase opens nothing, and revoking a device, which keeps
/// a seal that only its keep kept, doesn't bring the old one back.
#[test]
fn a_new_passphrase_retires_the_old_seal() {
    use crate::keys::Cost;
    let scratch = Scratch::new("new-passphrase");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let root = repo.found_user(b"correct horse", Cost::NONE).expect("found").0;
    let [(old, _)] = <[_; 1]>::try_from(repo.seals().expect("seals")).expect("one seal");
    // Other devices kept the seal too: one lost later, one revoked already,
    // whose keep counts for nothing now, but is a keep all the same
    let [lost, early] = [(); 2].map(|()| crate::keys::Key::generate().expect("key"));
    for (device, n) in [(&lost, 1), (&early, 2)] {
        repo.certify(&root, &device.id()).expect("certify");
        let keep = Claim::Keep(crate::claim::Keep::new([old.clone()]).expect("keep").again(n));
        repo.put_block(&keep.block(), CidVersion::V1).expect("put");
        sign(&repo, device, &keep.cid());
    }
    repo.revoke(&root, &early.id(), None).expect("revoke");

    let new = repo.batch(|repo| repo.change_passphrase(&root, b"battery staple", Cost::NONE)).expect("change");
    assert_eq!(repo.seals().expect("seals").iter().map(|(cid, _)| cid.clone()).collect::<Vec<_>>(), std::slice::from_ref(&new));
    assert!(repo.root(b"correct horse").is_err(), "the old passphrase opens nothing");
    assert_eq!(repo.root(b"battery staple").expect("root").id(), root.id());
    let claims = repo.claims().expect("claims");
    assert!(!claims.kept(old.multihash()).expect("kept") && claims.kept(new.multihash()).expect("kept"));

    repo.revoke(&root, &lost.id(), None).expect("revoke");
    assert!(!claims.kept(old.multihash()).expect("kept"), "retired, it stays let go of");
    assert!(repo.root(b"correct horse").is_err());
}

/// A user made now is named by a first event, through which the root
/// speaks, committed to a next key sealed with the recovery code.
#[test]
fn a_user_founded_now_is_named_by_a_first_event() {
    use crate::keys::Cost;
    let scratch = Scratch::new("first-event");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let device = repo.signer().expect("signer").id();
    let (root, code) = repo.found_user(b"correct horse", Cost::NONE).expect("found");
    let user = repo.user().expect("user").expect("a user");
    let first = repo.first().expect("first").expect("a first event");
    assert_eq!((user.clone(), first.root()), (first.name(), Some(&root.id())));
    assert_ne!(user, root.id(), "named by the event, not the key");
    assert_eq!(repo.root_keys().expect("roots"), vec![root.id()]);
    let claims = repo.claims().expect("claims");
    assert!(claims.authorizes(&user, &root.id()).expect("root") && claims.authorizes(&user, &device).expect("device"));
    assert_eq!(claims.users_of(&root.id()).expect("users"), { let mut both = vec![root.id(), user]; both.sort_by_key(Link::to_bytes); both });
    assert_eq!(repo.root(b"correct horse").expect("root").id(), root.id(), "sealed as before");
    assert_eq!(repo.root_anchor().expect("anchor"), Some(crate::claim::root_anchor(&root.id()).expect("anchor")), "the root key's");
    // The next key, hidden, opens with the code alone
    let secret = crate::keys::recovery_secret(&code);
    assert_eq!(crate::keys::hidden(&repo.next_key(secret.as_bytes()).expect("opens").id()).as_ref(), Some(first.next()));
    assert!(repo.next_key(b"correct horse").is_err());
    assert!(repo.batch(|repo| repo.name_user(&root, b"another", Cost::NONE)).is_err(), "named once");
}

/// A user named by their root key, as every one made before first events
/// was, is named by one once: what they and their devices signed counts as
/// before, their root anchor stays, and another account of theirs takes
/// the name up, unless the root has a second first event, a copy at work.
#[test]
fn a_user_named_by_their_root_key_is_named_by_a_first_event_once() {
    use crate::keys::Cost;
    let scratch = Scratch::new("named-by-key");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let device = repo.signer().expect("signer").id();
    // As found_user made users before
    let root = crate::keys::Key::generate().expect("key");
    repo.set_user(&root.id()).expect("user");
    repo.certify(&root, &device).expect("certify");
    repo.keep_root().expect("keep");
    repo.seal(&root, b"correct horse", Cost::NONE).expect("seal");
    let anchor = repo.root_anchor().expect("anchor").expect("one");
    let named = link(&raw(b"named"));
    repo.set_anchor(&anchor, &named).expect("set");
    let tagged = raw(b"tagged");
    repo.batch(|repo| repo.tag(&link(&tagged), &tag("kept")).map(drop)).expect("tag");
    // Another account here, of the same user, and a mesh the root founded
    repo.claims().expect("claims").set_user(4_000_000_000, &root.id()).expect("account");
    let genesis = repo.found_grants(&root).expect("grants");
    let laptop = crate::keys::Key::generate().expect("key").id();
    let shell = crate::grants::serve_command("shell").expect("command");
    repo.grant_devices(&root, &genesis, std::slice::from_ref(&laptop), std::slice::from_ref(&shell), &[]).expect("serve");

    let user = repo.batch(|repo| repo.name_user(&root, b"code", Cost::NONE)).expect("named");
    reach_is_as_walked(&repo, "named by a first event");
    assert_eq!(repo.user().expect("user"), Some(user.clone()));
    assert_ne!(user, root.id());
    assert!(repo.batch(|repo| repo.name_user(&root, b"again", Cost::NONE)).is_err(), "once");
    let claims = repo.claims().expect("claims");
    assert_eq!(claims.account(4_000_000_000).expect("account").and_then(|account| account.user), Some(user.clone()), "taken up");
    assert!(claims.authorizes(&user, &device).expect("device"), "certified by the root, which speaks for the user");
    assert_eq!(repo.root_anchor().expect("anchor"), Some(anchor.clone()), "the root key's still");
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(named));
    assert_eq!(claims.tags(tagged.cid().multihash()).expect("tags"), [tag("kept")], "what the device said counts as before");
    assert_eq!(repo.root(b"correct horse").expect("root").id(), root.id());
    // The mesh the root founded is the user's, as is what it gave devices
    let state = repo.grant_state(&genesis).expect("state").expect("a mesh");
    assert_eq!(state.founder(), &user);
    assert!(state.holds(&user, crate::grants::USER) && state.serves(&user, &laptop, &shell));
    // Revoking still takes the root, and the device goes
    let other = crate::keys::Key::generate().expect("key");
    repo.certify(&root, &other.id()).expect("certify");
    assert!(claims.authorizes(&user, &other.id()).expect("other"));
    repo.revoke(&root, &other.id(), None).expect("revoke");
    assert!(!claims.authorizes(&user, &other.id()).expect("revoked"));

    // A copy of a root that makes a second first event: neither's taken up
    let copied = crate::keys::Key::generate().expect("key");
    for n in 0..2u8 {
        let next = crate::keys::hidden(&crate::keys::Key::generate().expect("key").id()).expect("hidden");
        let first = Claim::User(crate::claim::User::new(copied.id(), next).expect("user"));
        repo.put_block(&first.block(), CidVersion::V1).expect("put");
        sign(&repo, &copied, &first.cid());
        let _ = n;
    }
    claims.set_user(4_000_000_001, &copied.id()).expect("account");
    repo.take_up_names().expect("take up");
    assert_eq!(claims.account(4_000_000_001).expect("account").and_then(|account| account.user), Some(copied.id()), "two first events: neither");
    assert_eq!(claims.user_of_root(&copied.id()).expect("user"), None, "it stands for neither");
}

/// A rotation makes the key the root committed to the user's root: the
/// new root signs again what the old one signed, so devices it certified
/// and the mesh it founded stand, and the user keeps their name; what the
/// old root signs after counts nowhere, though it still names the user.
#[test]
fn a_rotation_hands_the_root_to_the_key_committed_to() {
    use crate::keys::Cost;
    let scratch = Scratch::new("rotate");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let device = repo.signer().expect("signer").id();
    let (old, code) = repo.found_user(b"correct horse", Cost::NONE).expect("found");
    let user = repo.user().expect("user").expect("a user");
    let genesis = repo.found_grants(&old).expect("grants");
    let laptop = crate::keys::Key::generate().expect("key");
    repo.certify(&old, &laptop.id()).expect("certify");
    let claims = repo.claims().expect("claims");
    let next = repo.next_key(crate::keys::recovery_secret(&code).as_bytes()).expect("next");
    let cutoffs = claims.sign_heads(&old.id()).expect("heads");
    assert_eq!(cutoffs.len(), 1);
    let rotation = |code: &'static [u8], cutoffs| Rotation { passphrase: b"correct horse", code, cost: Cost::NONE, cutoffs };

    // Not by a key it wasn't committed to, nor from a root it isn't
    let stranger = crate::keys::Key::generate().expect("key");
    assert!(repo.rotate_root(&old, &stranger, rotation(b"new code", &cutoffs)).is_err(), "not committed to");
    assert!(repo.rotate_root(&stranger, &next, rotation(b"new code", &cutoffs)).is_err(), "not the root");

    let new = repo.rotate_root(&old, &next, rotation(b"new code", &cutoffs)).expect("rotate");
    assert_eq!(new, next.id());
    assert_eq!(repo.user().expect("user"), Some(user.clone()), "named as before");
    assert_eq!(claims.signing_root(&user).expect("root"), Some(new.clone()));
    assert_eq!(repo.root_keys().expect("roots"), { let mut both = vec![old.id(), new.clone()]; both.sort_by_key(Link::to_bytes); both });
    for key in [&old.id(), &new] {
        assert_eq!(claims.user_of_root(key).expect("user"), Some(user.clone()), "every root names the user");
    }
    assert!(claims.authorizes(&user, &new).expect("new") && !claims.authorizes(&user, &old.id()).expect("old"));
    for certified in [&device, &laptop.id()] {
        assert!(claims.authorizes(&user, certified).expect("device"), "certified by the old root, signed again");
    }
    let state = repo.grant_state(&genesis).expect("state").expect("a mesh");
    assert_eq!(state.founder(), &user);
    // Sealed anew with the passphrase; the old seal and the spent code open
    // nothing, the new code the key to succeed it
    assert_eq!(repo.root(b"correct horse").expect("root").id(), new);
    assert_eq!(repo.seals().expect("seals").len(), 1);
    assert!(repo.next_key(crate::keys::recovery_secret(&code).as_bytes()).is_err(), "spent");
    let then = repo.next_key(b"new code").expect("the new commitment");
    assert_eq!(repo.latest_root().expect("latest").map(|(_, next)| next), crate::keys::hidden(&then.id()));

    // What the old root signs now counts nowhere
    let late = crate::keys::Key::generate().expect("key");
    repo.certify(&old, &late.id()).expect("certify");
    assert!(!claims.authorizes(&user, &late.id()).expect("late"), "the old root signs nothing now");
    repo.certify(&next, &late.id()).expect("certify");
    assert!(claims.authorizes(&user, &late.id()).expect("late"), "the new root does");
    // A restore takes the new root, though the old seal's here too and
    // opens with the same passphrase
    assert_eq!(repo.restore_user(b"correct horse").expect("restore"), user);
    assert!(claims.authorizes(&user, &device).expect("device"));
}

/// Two rotations from the same event, both signed by the key committed
/// to, are a copy of it at work: neither counts, and the root stays.
#[test]
fn two_rotations_from_one_event_void_each_other() {
    use crate::keys::Cost;
    let scratch = Scratch::new("rotate-twice");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let (old, code) = repo.found_user(b"correct horse", Cost::NONE).expect("found");
    let user = repo.user().expect("user").expect("a user");
    let claims = repo.claims().expect("claims");
    let next = repo.next_key(crate::keys::recovery_secret(&code).as_bytes()).expect("next");
    let (event, _) = claims.latest_event(&user).expect("latest").expect("an event");
    let rotate = || {
        let then = crate::keys::hidden(&crate::keys::Key::generate().expect("key").id()).expect("hidden");
        let rotate = Claim::Rotate(crate::claim::Rotate::new(event.clone(), next.id(), then).expect("rotate"));
        repo.put_block(&rotate.block(), CidVersion::V1).expect("put");
        rotate.cid()
    };
    // Signed by a key it doesn't commit to, a rotation's nothing
    let stranger = crate::keys::Key::generate().expect("key");
    let forged = Claim::Rotate(crate::claim::Rotate::new(event.clone(), stranger.id(), crate::keys::hidden(&stranger.id()).expect("hidden")).expect("rotate"));
    repo.put_block(&forged.block(), CidVersion::V1).expect("put");
    sign(&repo, &stranger, &forged.cid());
    assert_eq!(claims.signing_root(&user).expect("root"), Some(old.id()), "not committed to");
    let first = rotate();
    sign(&repo, &next, &first);
    assert_eq!(claims.signing_root(&user).expect("root"), Some(next.id()), "one counts");
    let second = rotate();
    sign(&repo, &next, &second);
    assert_eq!(claims.signing_root(&user).expect("root"), Some(old.id()), "two void each other");
    assert!(claims.authorizes(&user, &old.id()).expect("old") && !claims.authorizes(&user, &next.id()).expect("next"));
}

#[test]
fn a_root_anchor_is_the_devices_then_the_users_naming_the_same() {
    let scratch = Scratch::new("root-anchor");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let device = repo.signer().expect("signer").id();
    let before = repo.root_anchor().expect("root").expect("a key, so a root");
    assert!(crate::claim::is_anchor(&before));
    assert_eq!(before, crate::claim::root_anchor(&device).expect("root"), "found from the key alone");
    let named = link(&raw(b"named"));
    repo.set_anchor(&before, &named).expect("set");

    let user = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let after = repo.root_anchor().expect("root").expect("root");
    assert_eq!(after, crate::claim::root_anchor(&user.id()).expect("root"), "the user's, so every device's");
    assert_ne!(after, before);
    assert_eq!(repo.anchor_value(&after).expect("value"), Some(named), "naming what the repo named");
}

#[test]
fn what_an_anchor_is_is_held_till_its_tombed_whatever_names_it() {
    let scratch = Scratch::new("root-kept");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let (inside, elsewhere) = (raw(b"inside"), raw(b"elsewhere"));
    let (mounted, other) = (repo.new_anchor().expect("anchor"), repo.new_anchor().expect("anchor"));
    for (anchor, block) in [(&mounted, &inside), (&other, &elsewhere)] {
        repo.put_block(block, CidVersion::V1).expect("put");
        repo.set_anchor(anchor, &link(block)).expect("set");
    }
    let t = scratch.path().join("t");
    std::fs::create_dir_all(&t).expect("mkdir");
    std::os::unix::fs::symlink(format!("/anchors/{mounted}"), t.join("wiki")).expect("symlink");
    std::os::unix::fs::symlink(format!("/anchors/{other}/x"), t.join("into")).expect("symlink");
    let top = AnyCid::V1(Importer::default().add_path(&t, &mut repo, &mut |_, _| {}).expect("import").expect("top").cid);
    let root = repo.root_anchor().expect("root").expect("root");
    repo.set_anchor(&root, &top).expect("set");
    // Every anchor standing holds what it is, mounted, linked into, or
    // named by nothing
    for block in [&inside, &elsewhere] {
        assert!(repo.referenced(block.cid().multihash()).expect("referenced"));
        assert!(repo.kept_under(block.cid().multihash()).expect("kept"));
    }
    assert!(repo.kept_under(top.multihash()).expect("kept"), "the root's, unkept");
    // An IPLD document's link to an anchor doesn't hold it up once it's
    // tombed
    let linked = raw(b"linked");
    let doc_anchor = repo.new_anchor().expect("anchor");
    repo.put_block(&linked, CidVersion::V1).expect("put");
    repo.set_anchor(&doc_anchor, &link(&linked)).expect("set");
    let doc = ipld_block(DAG_CBOR_CODEC, &crate::model::Ipld::Map(std::iter::once(("notes".to_owned(), crate::model::Ipld::Link(doc_anchor.clone()))).collect()));
    repo.put_block(&doc, CidVersion::V1).expect("put");
    repo.keep(&link(&doc)).expect("keep");
    assert!(repo.kept_under(linked.cid().multihash()).expect("kept"));
    repo.drop_anchor(&doc_anchor).expect("drop").expect("tomb");
    assert!(!repo.referenced(linked.cid().multihash()).expect("referenced"), "tombed, though a kept document links to it");
    assert!(!repo.kept_under(linked.cid().multihash()).expect("kept"));
    // Nor does a mount point
    repo.drop_anchor(&mounted).expect("drop").expect("tomb");
    assert!(!repo.referenced(inside.cid().multihash()).expect("referenced"), "tombed, though the root mounts it");
    assert!(repo.drop_anchor(&root).is_err(), "the root anchor isn't let go of");

    assert!(repo.keep_root().expect("keep").is_some());
    assert!(repo.keep_root().expect("keep").is_none(), "kept already");

    // Mount points indexed again from what's stored, as an older repo's are once
    repo.db().conn().execute("DELETE FROM refs", []).expect("forget");
    let refs = |repo: &Catalog| repo.db().conn().query_row("SELECT count(*) FROM refs", [], |row| row.get::<_, i64>(0)).expect("count");
    assert_eq!(refs(&repo), 0);
    assert_eq!(repo.index_mount_points().expect("index"), 1);
    assert_eq!(refs(&repo), 1, "the root's mount point, not the link into an anchor");
}

/// Rows of ids, two each.
type Pairs = Vec<(i64, i64)>;

/// Every holder's reach and edges, as rows, to see what's kept up is what
/// walking afresh finds.
fn reaches(repo: &Catalog) -> (Pairs, Pairs) {
    let rows = |sql: &str| repo.db().conn().prepare(sql).expect("prepare").query_map([], |row| Ok((row.get(0)?, row.get(1)?))).expect("query").collect::<rusqlite::Result<Vec<_>>>().expect("rows");
    (rows("SELECT block, holder FROM kept_reach ORDER BY 1, 2"), rows("SELECT holder, child FROM kept_edges ORDER BY 1, 2"))
}

/// What's kept up as blocks and claims arrive, in whatever order, is what a
/// walk afresh finds.
fn reach_is_as_walked(repo: &Catalog, when: &str) {
    let kept = reaches(repo);
    repo.claims().expect("claims").rebuild_kept().expect("rebuild");
    assert_eq!(kept, reaches(repo), "{when}");
}

/// An anchor whose reach was missed, as some order of claims arriving
/// once left most of a mesh's, holds nothing till it's walked: the guard
/// finds it by its having no reach at all, and walks it as a rebuild would.
#[test]
fn a_holder_whose_reach_was_missed_is_walked_when_looked_for() {
    let scratch = Scratch::new("missed-holder");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let value = raw(b"what the anchor is");
    repo.put_block(&value, CidVersion::V1).expect("put");
    let anchor = repo.new_anchor().expect("anchor");
    repo.set_anchor(&anchor, &link(&value)).expect("set");
    assert!(repo.kept_under(value.cid().multihash()).expect("kept"));
    assert_eq!(repo.walk_missed_holders().expect("walk"), 0, "none missed");
    let walked = reaches(&repo);

    let id = repo.db().lookup(anchor.multihash()).expect("lookup").expect("an id");
    repo.db().conn().execute("DELETE FROM kept_reach WHERE holder = ?1", [id]).expect("forget");
    assert!(!repo.kept_under(value.cid().multihash()).expect("kept"), "missed, it holds nothing");
    assert_eq!(repo.walk_missed_holders().expect("walk"), 1);
    assert!(repo.kept_under(value.cid().multihash()).expect("kept"));
    assert_eq!(reaches(&repo), walked, "as it was walked before");
    assert_eq!(repo.walk_missed_holders().expect("walk"), 0, "and once");
}

/// Who's authorized, found stale as a repo opens, as another build or a
/// crash can leave it, is worked out again, and what's held with it: a
/// walk made while it was stale held nothing of the user's.
#[test]
fn reach_is_walked_again_when_who_is_authorized_is_found_stale_on_opening() {
    let scratch = Scratch::new("stale-authorized");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let device = repo.signer().expect("signer").id();
    let root = crate::keys::Key::generate().expect("key");
    repo.set_user(&root.id()).expect("user");
    repo.certify(&root, &device).expect("certify");
    let value = raw(b"what the anchor is");
    repo.put_block(&value, CidVersion::V1).expect("put");
    let anchor = repo.new_anchor().expect("anchor");
    repo.set_anchor(&anchor, &link(&value)).expect("set");
    assert!(repo.kept_under(value.cid().multihash()).expect("kept"));
    let walked = reaches(&repo);

    // Stale, and walked so: the device's set counts for no one
    let claims = repo.claims().expect("claims");
    repo.db().conn().execute_batch("DELETE FROM authorized WHERE key <> user").expect("stale");
    claims.rebuild_kept().expect("rebuild");
    assert!(!repo.kept_under(value.cid().multihash()).expect("kept"), "walked while stale, it holds nothing");
    drop(repo);

    let repo = Catalog::open_repo(scratch.path()).expect("open again");
    assert!(repo.claims().expect("claims").is_authorized_current().expect("current"));
    assert!(repo.kept_under(value.cid().multihash()).expect("kept"), "held again");
    assert_eq!(reaches(&repo), walked, "as it was walked before");
}

#[test]
fn what_each_holder_holds_is_kept_up_as_blocks_and_claims_come_and_go() {
    use crate::model::Ipld;
    let scratch = Scratch::new("holders");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let doc = |links: Vec<Link>| ipld_block(DAG_CBOR_CODEC, &Ipld::List(links.into_iter().map(Ipld::Link).collect()));
    let kept = |block: &Block| repo.kept_under(block.cid().multihash()).expect("kept");

    // Kept before it's here, then fetched from the top down
    let (leaf, other) = (raw(b"leaf"), raw(b"other"));
    let sub = doc(vec![link(&leaf)]);
    let top = doc(vec![link(&sub), link(&other)]);
    repo.keep(&link(&top)).expect("keep");
    for block in [&top, &sub, &leaf] {
        repo.put_block(block, CidVersion::V1).expect("put");
        assert!(kept(block), "arriving under a keep");
    }
    reach_is_as_walked(&repo, "fetched top down");

    // Here from the bottom up, then set as an anchor's value
    let (low, mid) = (raw(b"low"), raw(b"mid"));
    let high = doc(vec![link(&low), link(&mid)]);
    for block in [&low, &mid, &high] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    assert!(!kept(&low));
    let anchor = repo.new_anchor().expect("anchor");
    repo.set_anchor(&anchor, &link(&high)).expect("set");
    assert!(kept(&low) && kept(&high));
    reach_is_as_walked(&repo, "set after its blocks");

    // A keep of what's held already: what held it stops there, and holds
    // it through it while the keep stands and after
    repo.keep_copies(&link(&sub), 3).expect("keep");
    assert_eq!(repo.copies_wanted(leaf.cid().multihash(), 2).expect("copies"), Some(3), "the nearest keep says");
    reach_is_as_walked(&repo, "a keep inside a keep");
    repo.unkeep(&link(&sub)).expect("unkeep");
    assert!(kept(&leaf), "the outer keep holds it still");
    assert_eq!(repo.copies_wanted(leaf.cid().multihash(), 2).expect("copies"), Some(2));
    repo.unkeep(&link(&top)).expect("unkeep");
    assert!(!kept(&leaf) && !kept(&top), "nothing holds it");
    reach_is_as_walked(&repo, "keeps tombed");

    // An anchor's count is the nearest keep's above it, through the
    // anchors linking to it
    let (inner, inner_leaf) = (repo.new_anchor().expect("anchor"), raw(b"inner"));
    repo.put_block(&inner_leaf, CidVersion::V1).expect("put");
    repo.set_anchor(&inner, &link(&inner_leaf)).expect("set");
    let outer_doc = doc(vec![inner.clone()]);
    repo.put_block(&outer_doc, CidVersion::V1).expect("put");
    let outer = repo.new_anchor().expect("anchor");
    repo.set_anchor(&outer, &link(&outer_doc)).expect("set");
    let wanted = |block: &Block| repo.copies_wanted(block.cid().multihash(), 2).expect("copies");
    assert_eq!(wanted(&inner_leaf), Some(2), "no keep says");
    repo.keep_copies(&outer, 4).expect("keep");
    assert_eq!(wanted(&inner_leaf), Some(4), "the outer anchor's keep says");
    repo.keep_copies(&inner, 1).expect("keep");
    assert_eq!(wanted(&inner_leaf), Some(1), "its own keep is nearer");
    assert_eq!(wanted(&outer_doc), Some(4));
    reach_is_as_walked(&repo, "anchors linking anchors");

    // An anchor tombed holds nothing, whoever links to it
    repo.drop_anchor(&inner).expect("drop").expect("tomb");
    assert!(!kept(&inner_leaf));
    assert!(kept(&outer_doc));
    reach_is_as_walked(&repo, "an anchor tombed");
}

#[test]
fn the_nearest_keep_says_how_many_copies_and_the_most_of_any_path() {
    use crate::model::Ipld;
    let scratch = Scratch::new("copies");
    let repo = Catalog::open_repo(scratch.path()).expect("open");
    let doc = |links: Vec<Link>| ipld_block(DAG_CBOR_CODEC, &Ipld::List(links.into_iter().map(Ipld::Link).collect()));
    let leaf = raw(b"leaf");
    let sub = doc(vec![link(&leaf)]);
    let top = doc(vec![link(&sub)]);
    for block in [&leaf, &sub, &top] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    let wanted = |block: &Block| repo.copies_wanted(block.cid().multihash(), 2).expect("copies");
    let target = |block: &Block| repo.copies_target(block.cid().multihash(), 2).expect("target");
    assert_eq!(wanted(&leaf), None, "nothing keeps it");
    assert_eq!(target(&leaf), 2, "so the mesh's target");

    // Kept through an anchor: what the mesh runs with
    let anchor = repo.new_anchor().expect("anchor");
    repo.set_anchor(&anchor, &link(&top)).expect("set");
    repo.keep(&anchor).expect("keep");
    assert_eq!(wanted(&leaf), Some(2));
    assert_eq!(target(&leaf), 2, "no keep states a count: nothing walked");

    // A nearer keep says otherwise for what's under it
    repo.keep_copies(&link(&sub), 1).expect("keep");
    assert_eq!(wanted(&leaf), Some(1));
    assert_eq!(target(&leaf), 1, "once one does, it's walked");
    assert_eq!(target(&top), 2);
    assert_eq!(wanted(&sub), Some(1));
    assert_eq!(wanted(&top), Some(2), "not above it");

    // What's under two keeps is as safe as the more careful
    let precious = doc(vec![link(&leaf), link(&leaf)]);
    repo.put_block(&precious, CidVersion::V1).expect("put");
    repo.keep_copies(&link(&precious), 3).expect("keep");
    assert_eq!(wanted(&leaf), Some(3));
    assert_eq!(wanted(&sub), Some(1));
}

#[test]
fn claims_count_only_when_an_authorized_key_signs_them() {
    let root = crate::keys::Key::generate().expect("key");
    let (router, _) = signed_router(&root);
    let claims = router.claims().expect("claims");
    let block = raw(b"kept");
    let kept = || claims.kept(block.cid().multihash()).expect("kept");

    // Unsigned, as from a CAR or another user's mesh
    let keep = Claim::Keep(crate::claim::Keep::new([link(&block)]).expect("keep"));
    router.put_block(&keep.block(), CidVersion::V1).expect("put");
    assert!(!kept());
    // Signed by a key nobody certified
    let stranger = crate::keys::Key::generate().expect("key");
    sign(&router, &stranger, &keep.cid());
    assert!(!kept());
    // Until the root certifies it
    router.certify(&root, &stranger.id()).expect("certify");
    assert!(kept());

    // A device can't certify another
    let other = crate::keys::Key::generate().expect("key");
    let device = router.certify(&stranger, &other.id()).expect("certify");
    assert!(!claims.authorized(&other.id()).expect("authorized"));
    // Nor revoke one
    let tomb = Claim::Tomb(crate::claim::Tomb::new([device]).expect("tomb"));
    router.put_block(&tomb.block(), CidVersion::V1).expect("put");
    sign(&router, &stranger, &tomb.cid());
    assert!(claims.authorized(&stranger.id()).expect("authorized"));

    // A tomb nobody authorized signed doesn't retract
    let tomb = Claim::Tomb(crate::claim::Tomb::new([keep.cid()]).expect("tomb"));
    router.put_block(&tomb.block(), CidVersion::V1).expect("put");
    assert!(kept());
    sign(&router, &crate::keys::Key::generate().expect("key"), &tomb.cid());
    assert!(kept());
    sign(&router, &stranger, &tomb.cid());
    assert!(!kept());
}

#[test]
fn a_tampered_signature_is_no_claim() {
    let root = crate::keys::Key::generate().expect("key");
    let (router, device) = signed_router(&root);
    let keep = Claim::Keep(crate::claim::Keep::new([link(&raw(b"kept"))]).expect("keep"));
    let sign = crate::claim::Sign::new(&device, [keep.cid()], None, 1).expect("sign");
    let forged = crate::claim::Sign::from_parts([keep.cid()], device.id(), 2, None, sign.sig().to_vec()).expect("sign");
    let unlinked = crate::claim::Sign::from_parts([keep.cid()], device.id(), 1, Some(keep.cid()), sign.sig().to_vec()).expect("sign");
    assert!(!unlinked.verify(), "prev is signed too");
    assert!(sign.verify() && !forged.verify());
    // Just dag-cbor, to the claim store
    assert_eq!(router.put_block(&Claim::Sign(forged).block(), CidVersion::V1).expect("put"), "ipld");
    router.put_block(&keep.block(), CidVersion::V1).expect("put");
    assert!(!router.claims().expect("claims").kept(keep.target()[0].multihash()).expect("kept"));
}

#[test]
fn revoking_a_device_unsigns_what_it_alone_said_after_its_cutoff() {
    let root = crate::keys::Key::generate().expect("key");
    let (router, _) = signed_router(&root);
    let claims = router.claims().expect("claims");
    let lost = crate::keys::Key::generate().expect("key");
    router.certify(&root, &lost.id()).expect("certify");
    let (before, after, both, forged) = (raw(b"before"), raw(b"after"), raw(b"both"), raw(b"forged"));
    let keep = |block: &Block| Claim::Keep(crate::claim::Keep::new([link(block)]).expect("keep"));
    for block in [&before, &after, &both, &forged] {
        router.put_block(&keep(block).block(), CidVersion::V1).expect("put");
    }
    let sign = |blocks: &[&Block], prev: Option<Link>, at| {
        let sign = Claim::Sign(crate::claim::Sign::new(&lost, blocks.iter().map(|block| keep(block).cid()), prev, at).expect("sign"));
        router.put_block(&sign.block(), CidVersion::V1).expect("put");
        sign.cid()
    };
    // Its chain: before and both at 10, then after at 30
    let first = sign(&[&before, &both], None, 10);
    let second = sign(&[&after], Some(first.clone()), 30);
    assert_eq!(claims.head(&lost.id()).expect("head"), Some(second.clone()));
    router.put_claim(&keep(&both)).expect("signed here too");
    let kept = |block: &Block| claims.kept(block.cid().multihash()).expect("kept");
    assert!(kept(&before) && kept(&after) && kept(&both));
    assert_eq!(router.cutoff_at(&lost.id(), 20).expect("cutoff"), Some(first.clone()));
    assert_eq!(router.cutoff_at(&lost.id(), 5).expect("cutoff"), None);
    assert_eq!(router.cutoff_at(&lost.id(), 40).expect("cutoff"), Some(second));

    // A thief, with a copy of the key, backdates a sign to before then
    sign(&[&forged], Some(first.clone()), 15);
    assert!(kept(&forged));
    assert_eq!(router.forks(&lost.id()).expect("forks"), [Some(first.clone())]);
    assert!(router.cutoff_at(&lost.id(), 20).is_err(), "times aren't to be trusted once it forks");

    // Lost after its first sign: what that signed is signed again here,
    // and nothing after, backdated or not
    assert_eq!(router.revoke(&root, &lost.id(), Some(&first)).expect("revoke"), 1);
    assert!(!claims.authorized(&lost.id()).expect("authorized"));
    assert!(kept(&before) && !kept(&after) && kept(&both) && !kept(&forged));
    assert_eq!(router.devices().expect("devices").iter().filter(|(_, ok)| *ok).count(), 1);
}

/// A sign collected, for all it signs being gone, leaves its place in its
/// key's chain: what's before it is trusted still, the next sign follows
/// the last made rather than forking, and one that comes back is one.
#[test]
fn a_collected_sign_keeps_its_place_in_its_chain() {
    let root = crate::keys::Key::generate().expect("key");
    let (router, _) = signed_router(&root);
    let claims = router.claims().expect("claims");
    let device = crate::keys::Key::generate().expect("key");
    router.certify(&root, &device.id()).expect("certify");
    let keep = |name: &[u8]| Claim::Keep(crate::claim::Keep::new([link(&raw(name))]).expect("keep"));
    let sign = |name: &[u8], prev: Option<Link>, at| {
        router.put_block(&keep(name).block(), CidVersion::V1).expect("put");
        let sign = Claim::Sign(crate::claim::Sign::new(&device, [keep(name).cid()], prev, at).expect("sign"));
        router.put_block(&sign.block(), CidVersion::V1).expect("put");
        sign
    };
    let first = sign(b"first", None, 10).cid();
    let second = sign(b"second", Some(first), 20);
    let third = sign(b"third", Some(second.cid()), 30).cid();
    let last = sign(b"last", Some(third.clone()), 40).cid();
    let before = claims.signed_only_by(&device.id(), &third).expect("signed");
    assert_eq!(before.len(), 3);

    // One in the middle goes, and the last
    for gone in [&second.cid(), &last] {
        claims.remove(gone.multihash()).expect("remove");
    }
    assert!(claims.signed_only_by(&device.id(), &third).expect("signed").contains(&keep(b"first").cid()), "what's before the one gone");
    assert_eq!(router.cutoff_at(&device.id(), 35).expect("cutoff"), Some(third));
    assert_eq!(claims.head(&device.id()).expect("head"), Some(last.clone()), "the next follows the last made");
    assert_eq!(claims.sign_heads(&device.id()).expect("heads"), std::slice::from_ref(&last));
    assert!(claims.sign_gaps(&device.id()).expect("gaps").is_empty());
    assert!(router.forks(&device.id()).expect("forks").is_empty());
    assert_eq!(claims.signs_by(&device.id()).expect("signs").iter().map(|signed| signed.claims).collect::<Vec<_>>(), [1, 0, 1, 0]);

    // Back from a member, it's had once
    router.put_block(&second.block(), CidVersion::V1).expect("put");
    assert_eq!(claims.signs_by(&device.id()).expect("signs").len(), 4);
    assert!(router.forks(&device.id()).expect("forks").is_empty());

    // One never had is a gap, until it comes
    let missed = Claim::Sign(crate::claim::Sign::new(&device, [keep(b"missed").cid()], Some(last), 50).expect("sign"));
    sign(b"later", Some(missed.cid()), 60);
    assert_eq!(claims.sign_gaps(&device.id()).expect("gaps"), [missed.cid()]);
    router.put_block(&missed.block(), CidVersion::V1).expect("put");
    assert!(claims.sign_gaps(&device.id()).expect("gaps").is_empty());
}

/// A revoked machine serves nothing, whoever said it did and whatever's
/// trusted of what it said, and is no machine by name; another's routes
/// stand.
#[test]
fn a_revoked_machine_serves_nothing_and_goes_by_no_name() {
    use crate::machine;
    let root = crate::keys::Key::generate().expect("key");
    let (mut router, device) = signed_router(&root);
    let [theseus, miny] = [(); 2].map(|()| crate::keys::Key::generate().expect("key"));
    for machine in [&theseus, &miny] {
        router.certify(&root, &machine.id()).expect("certify");
    }
    // Theseus keeps its shell's anchor and names itself, as its node does
    router.set_signer(theseus.clone()).expect("signer");
    let shell = machine::keep(&mut router, &theseus.id(), machine::SHELL).expect("keep");
    router.name_device(&theseus.id(), "theseus").expect("name");
    router.set_signer(device).expect("signer");
    // And this device routes anchors to it, and to miny
    let [agents, music] = ["agents", "music"].map(|what| machine::anchor(&root.id(), what).expect("anchor"));
    router.serve_anchor(&agents, &machine::node_of(&theseus.id()), "agents", false).expect("serve");
    router.serve_anchor(&music, &machine::node_of(&miny.id()), "music", false).expect("serve");
    assert_eq!(machine::named(&router, "theseus").expect("named"), Some(theseus.id()));

    // Lost, trusting all it said: the route it made itself isn't trusted
    let head = router.claims().expect("claims").head(&theseus.id()).expect("head").expect("signed");
    let costs = router.revocation_costs(&theseus.id(), std::slice::from_ref(&head)).expect("costs");
    assert!(matches!(costs.as_slice(), [Claim::Serve(serve)] if serve.node() == machine::node_of(&theseus.id())), "{costs:?}");
    router.revoke(&root, &theseus.id(), Some(&head)).expect("revoke");
    assert_eq!(router.serving(&shell).expect("serving"), None);
    assert_eq!(router.serving(&agents).expect("serving"), None, "what this said of it too");
    assert!(router.serving(&music).expect("serving").is_some_and(|serve| serve.node() == machine::node_of(&miny.id())));
    assert_eq!(machine::named(&router, "theseus").expect("named"), None);
    assert!(machine::anchors(&router).expect("anchors").is_empty());
}

/// Split from the machine, the account signs with a device key of its
/// own: what the machine key signed counts still, signed again, and what
/// it signs from then on doesn't; it serves what it served, by its name,
/// and a catalog opened before is refused its signing.
#[test]
fn a_split_gives_the_account_a_device_apart_from_the_machine() {
    use crate::machine;
    let scratch = Scratch::new("split");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let stale = Catalog::open_repo(scratch.path()).expect("open");
    let machine_key = repo.signer().expect("signer").clone();
    let (root, _) = repo.found_user(b"correct horse", crate::keys::Cost::NONE).expect("found");
    let user = repo.user().expect("user").expect("a user");
    let before = raw(b"kept before");
    repo.put_block(&before, CidVersion::V1).expect("put");
    repo.keep(&link(&before)).expect("keep");
    let shell = machine::keep(&mut repo, &machine_key.id(), machine::SHELL).expect("keep");
    repo.name_device(&machine_key.id(), "theseus").expect("name");
    let heads = repo.claims().expect("claims").sign_heads(&machine_key.id()).expect("heads");
    assert_eq!(heads.len(), 1);

    let device = crate::keys::Key::generate().expect("key");
    assert!(repo.split(&root, device.clone(), &heads).expect("split") > 0);
    assert_eq!(repo.signer().map(crate::keys::Key::id), Some(device.id()));
    let claims = repo.claims().expect("claims");
    assert!(claims.authorizes(&user, &device.id()).expect("device"));
    assert!(!claims.authorizes(&user, &machine_key.id()).expect("machine"), "the machine speaks for the user no more");
    let kept = |block: &Block| claims.kept(block.cid().multihash()).expect("kept");
    assert!(kept(&before), "signed again with the device key");
    assert!(repo.serving(&shell).expect("serving").is_some_and(|serve| serve.node() == machine::node_of(&machine_key.id())));
    assert_eq!(machine::named(&repo, "theseus").expect("named"), Some(machine_key.id()), "a machine still, by name");

    // What it says now counts, signed with the device key
    let after = raw(b"kept after");
    repo.put_block(&after, CidVersion::V1).expect("put");
    repo.keep(&link(&after)).expect("keep");
    assert!(kept(&after));
    // What the machine key signs now counts for no one, and a catalog
    // opened before the split, signing with it, is refused
    let stray = raw(b"kept by the machine key");
    stale.put_block(&stray, CidVersion::V1).expect("put");
    assert!(stale.keep(&link(&stray)).is_err(), "signing with the machine key");
    let stray_keep = Claim::Keep(crate::claim::Keep::new([link(&stray)]).expect("keep"));
    repo.sign_with_key(&machine_key, [stray_keep.cid()]).expect("sign");
    assert!(!kept(&stray));
}

#[test]
fn a_batch_says_what_it_says_in_one_sign_and_signs_follow_each_other() {
    let root = crate::keys::Key::generate().expect("key");
    let (mut router, device) = signed_router(&root);
    let (a, b, c) = (raw(b"a"), raw(b"b"), raw(b"c"));
    let claims = |router: &Catalog| router.claims().expect("claims").signs_by(&device.id()).expect("signs");
    router.keep(&link(&a)).expect("keep");
    let [first] = <[_; 1]>::try_from(claims(&router)).expect("one sign");
    assert_eq!((first.prev.as_ref(), first.claims), (None, 1));
    router.batch(|router| {
        router.keep(&link(&b))?;
        router.tag(&link(&b), &tag("bee"))?;
        router.keep(&link(&c))?;
        Ok::<_, Error>(())
    }).expect("batch");
    let signs = claims(&router);
    assert_eq!(signs.len(), 2);
    assert_eq!(signs.get(1).map(|signed| (signed.prev.clone(), signed.claims)), Some((Some(first.sign), 3)));
    let store = router.claims().expect("claims");
    assert!(store.kept(b.cid().multihash()).expect("kept") && store.kept(c.cid().multihash()).expect("kept"));
    assert_eq!(store.tags(b.cid().multihash()).expect("tags"), [tag("bee")]);
    // A batch that fails signs nothing
    let failed: Result<()> = router.batch(|router| {
        router.keep(&link(&raw(b"d")))?;
        Err(Error::NoClaims)
    });
    assert!(failed.is_err());
    assert_eq!(claims(&router).len(), 2);
    assert!(router.forks(&device.id()).expect("forks").is_empty());
}

#[test]
fn what_a_device_said_before_it_had_a_user_counts_once_the_user_certifies_it() {
    let mut router = router();
    let device = crate::keys::Key::generate().expect("key");
    router.set_signer(device.clone()).expect("signer");
    let block = raw(b"kept");
    router.keep(&link(&block)).expect("keep");
    let kept = |router: &Catalog| router.claims().expect("claims").kept(block.cid().multihash()).expect("kept");
    assert!(kept(&router));
    // Joining a user that hasn't certified it yet
    let root = crate::keys::Key::generate().expect("key");
    router.set_user(&root.id()).expect("user");
    assert!(!kept(&router));
    router.certify(&root, &device.id()).expect("certify");
    assert!(kept(&router));
    // Another user's, merging: certified by that one, it counts there too
    let other = crate::keys::Key::generate().expect("key");
    router.set_user(&other.id()).expect("user");
    assert!(!kept(&router));
    router.certify(&other, &device.id()).expect("certify");
    assert!(kept(&router));
}

#[test]
fn accounts_see_what_counts_for_them_and_collecting_respects_them_all() {
    use crate::keys::{Cost, Key};
    let scratch = Scratch::new("accounts");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let (a, b) = (raw(b"alice's"), raw(b"bob's"));
    for block in [&a, &b] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    let owner = repo.signer().expect("signer").clone();
    let me = repo.uid();
    let bob = me.wrapping_add(1);
    let bobs = Key::generate().expect("key");
    let tags = |repo: &Catalog, block: &Block| repo.claims().expect("claims").tags(block.cid().multihash()).expect("tags");
    let kept = |repo: &Catalog, block: &Block| repo.claims().expect("claims").kept(block.cid().multihash()).expect("kept");
    let referenced = |repo: &Catalog, block: &Block| repo.referenced(block.cid().multihash()).expect("referenced");

    let alices_keep = repo.keep(&link(&a)).expect("keep");
    repo.tag(&link(&a), &tag("alice")).expect("tag");
    repo.act_for(bob, bobs.clone()).expect("act");
    repo.keep(&link(&b)).expect("keep");
    repo.tag(&link(&a), &tag("bob")).expect("tag");
    // Bob sees his own
    assert_eq!(tags(&repo, &a), [tag("bob")]);
    assert!(kept(&repo, &b) && !kept(&repo, &a));
    // A tomb of Alice's keep, signed by Bob, retracts nothing of hers
    let tomb = Claim::Tomb(Tomb::new([alices_keep]).expect("tomb"));
    repo.put_claim(&tomb).expect("tomb");

    repo.act_for(me, owner.clone()).expect("act");
    assert_eq!(tags(&repo, &a), [tag("alice")]);
    assert!(kept(&repo, &a) && !kept(&repo, &b));
    // Collecting respects everyone's keeps, whoever's acting
    assert!(referenced(&repo, &a) && referenced(&repo, &b));
    let accounts = repo.claims().expect("claims").accounts().expect("accounts");
    assert_eq!(accounts.iter().map(|account| (account.uid, account.device.clone())).collect::<Vec<_>>(), [(me, Some(owner.id())), (bob, Some(bobs.id()))]);

    // Bob stops keeping his: nothing keeps it now
    repo.act_for(bob, bobs.clone()).expect("act");
    repo.unkeep(&link(&b)).expect("unkeep");
    assert!(!referenced(&repo, &b));
    // Bob makes a mesh of his own: what he said still counts for him
    let root = repo.found_user(b"bob's", Cost::NONE).expect("found").0;
    assert_eq!(repo.user().expect("user"), Some(repo.speaks_for(&root).expect("user")));
    assert_eq!(tags(&repo, &a), [tag("bob")]);
    assert_eq!(repo.devices().expect("devices"), [(bobs.id(), true)]);
    repo.act_for(me, owner).expect("act");
    assert!(repo.user().expect("user").is_none());
    assert_eq!(tags(&repo, &a), [tag("alice")]);
    assert!(repo.devices().expect("devices").is_empty(), "Bob's user certified no device of Alice's");
}

#[test]
fn a_repo_from_when_there_was_one_user_keeps_it() {
    let scratch = Scratch::new("one-user");
    let root = crate::keys::Key::generate().expect("key");
    let db = Db::open(&scratch.path().join("blocks.db")).expect("db");
    let key = db.intern(root.id().multihash()).expect("intern");
    db.conn().execute_batch("CREATE TABLE users (key INTEGER PRIMARY KEY); CREATE TABLE authorized (key INTEGER PRIMARY KEY);").expect("old");
    db.conn().execute("INSERT INTO users (key) VALUES (?1)", [key]).expect("user");
    let repo = Catalog::standard(db).expect("open");
    assert_eq!(repo.user().expect("user"), Some(root.id()));
    assert!(repo.claims().expect("claims").authorized(&root.id()).expect("authorized"));
}

#[test]
fn what_another_account_says_isnt_for_this_ones_mesh() {
    let scratch = Scratch::new("withheld");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let block = raw(b"both");
    repo.put_block(&block, CidVersion::V1).expect("put");
    let owner = repo.signer().expect("signer").clone();
    let me = repo.uid();
    let other = crate::keys::Key::generate().expect("key");
    repo.act_for(me.wrapping_add(1), other.clone()).expect("act");
    let theirs = repo.tag(&link(&block), &tag("theirs")).expect("tag");
    let shared = repo.keep(&link(&block)).expect("keep");
    repo.act_for(me, owner.clone()).expect("act");
    let mine = repo.tag(&link(&block), &tag("mine")).expect("tag");
    repo.keep(&link(&block)).expect("keep");

    let signs = |key: &crate::keys::Key| repo.claims().expect("claims").signs_by(&key.id()).expect("signs");
    assert!(repo.withheld(&theirs).expect("withheld"));
    assert!(signs(&other).iter().all(|signed| repo.withheld(&signed.sign).expect("withheld")));
    assert!(!repo.withheld(&mine).expect("withheld"));
    assert!(!repo.withheld(&shared).expect("withheld"), "this account signed it too");
    assert!(signs(&owner).iter().all(|signed| !repo.withheld(&signed.sign).expect("withheld")));
    assert!(!repo.withheld(&link(&block)).expect("withheld"), "blocks are anyone's");
    // And the other way about
    repo.act_for(me.wrapping_add(1), other).expect("act");
    assert!(repo.withheld(&mine).expect("withheld") && !repo.withheld(&theirs).expect("withheld"));
}

#[test]
fn an_account_sees_only_the_blocks_in_its_repo() {
    let scratch = Scratch::new("visible");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let (mine, theirs, both) = (raw(b"mine"), raw(b"theirs"), raw(b"both"));
    let owner = repo.signer().expect("signer").clone();
    let me = repo.uid();
    let bob = me.wrapping_add(1);
    let bobs = crate::keys::Key::generate().expect("key");
    let visible = |repo: &Catalog, block: &Block| repo.visible(block.cid().multihash()).expect("visible");
    let others = |repo: &Catalog, block: &Block| repo.visible_to_others(block.cid().multihash()).expect("others");

    repo.put_block(&mine, CidVersion::V1).expect("put");
    repo.put_block(&both, CidVersion::V1).expect("put");
    repo.keep(&link(&both)).expect("keep");
    repo.act_for(bob, bobs.clone()).expect("act");
    repo.put_block(&theirs, CidVersion::V1).expect("put");
    assert!(visible(&repo, &theirs) && !visible(&repo, &mine) && !visible(&repo, &both));
    assert!(others(&repo, &mine) && others(&repo, &both) && !others(&repo, &theirs));

    repo.act_for(me, owner.clone()).expect("act");
    assert!(visible(&repo, &mine) && visible(&repo, &both) && !visible(&repo, &theirs));
    assert!(others(&repo, &theirs) && !others(&repo, &mine));

    // Past the grace period, only what a keep of one's own reaches
    repo.db.conn().execute("UPDATE holdings SET since = 0", []).expect("age");
    assert!(!visible(&repo, &mine) && visible(&repo, &both));
    repo.act_for(bob, bobs.clone()).expect("act");
    assert!(!visible(&repo, &theirs));
    repo.keep(&link(&theirs)).expect("keep");
    assert!(visible(&repo, &theirs) && !visible(&repo, &both));
    assert!(!visible(&repo, &raw(b"never put")));
    // Its signature of the keep is its own, and not another's; the keep,
    // dissolved, is its own CID, which hides nothing
    let signs = repo.claims().expect("claims").signs_by(&bobs.id()).expect("signs");
    let sign = &signs.last().expect("sign").sign;
    repo.db.conn().execute("UPDATE holdings SET since = 0", []).expect("age");
    assert!(repo.visible(sign.multihash()).expect("visible"));
    repo.act_for(me, owner).expect("act");
    assert!(!repo.visible(sign.multihash()).expect("visible"));
}

#[test]
fn another_accounts_dissolved_claims_are_withheld_too() {
    let scratch = Scratch::new("dissolved-withheld");
    let mut repo = Catalog::open_repo(scratch.path()).expect("open");
    let block = raw(b"tagged");
    repo.put_block(&block, CidVersion::V1).expect("put");
    let owner = repo.signer().expect("signer").clone();
    let me = repo.uid();
    let mine = repo.tag(&link(&block), &tag("mine")).expect("tag");
    assert_eq!(mine.hashcode(), crate::block::IDENTITY, "dissolved");
    repo.act_for(me.wrapping_add(1), crate::keys::Key::generate().expect("key")).expect("act");
    assert!(!repo.visible(mine.multihash()).expect("visible"), "the owner's, dissolved or not");
    // An identity block that isn't a claim hides nothing
    assert!(repo.visible(tag("mine").multihash()).expect("visible"));
    repo.act_for(me, owner).expect("act");
    assert!(repo.visible(mine.multihash()).expect("visible"));
}

/// Copy a directory tree, as a fixture is copied before opening, since
/// opening upgrades a repo in place.
fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for entry in std::fs::read_dir(from).expect("read_dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

/// A repo an older build made can hold a user's first event now, and a
/// rotation of their root.
fn holds_a_first_event_now(repo: &Catalog, name: &str) {
    let (root, next) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
    let first = crate::claim::User::new(root.id(), crate::keys::hidden(&next.id()).expect("hidden")).expect("user");
    let claim = Claim::User(first.clone());
    repo.put_block(&claim.block(), CidVersion::V1).expect("put");
    sign(repo, &root, &claim.cid());
    let claims = repo.claims().expect("claims");
    assert_eq!(claims.firsts(&root.id()).expect("firsts"), vec![first.clone()], "{name}");
    assert_eq!(claims.roots_of(&first.name()).expect("roots"), vec![root.id()], "{name}");
    let then = crate::keys::hidden(&crate::keys::Key::generate().expect("key").id()).expect("hidden");
    let rotate = Claim::Rotate(crate::claim::Rotate::new(first.name(), next.id(), then).expect("rotate"));
    repo.put_block(&rotate.block(), CidVersion::V1).expect("put");
    sign(repo, &next, &rotate.cid());
    assert_eq!(claims.signing_root(&first.name()).expect("root"), Some(next.id()), "{name}");
    assert_eq!(claims.user_of_root(&root.id()).expect("user"), Some(first.name()), "{name}: the old root names them still");
}

/// What a fixture says of its blocks is still said, and more can be: notes,
/// and tags given again.
fn fixture_says(repo: &Catalog, name: &str, expect: &std::collections::HashMap<String, Link>, fixture_tag: &Link) {
    use crate::claim::{Attr, Value};
    let claims = repo.claims().expect("claims");
    let notes = |of: &Link| -> Vec<String> {
        repo.attrs_of(of.multihash()).expect("attrs").remove(Attr::NOTE).unwrap_or_default().iter().filter_map(|(_, attr)| attr.value()).map(ToString::to_string).collect()
    };
    if let Some(noted) = expect.get("noted") {
        assert_eq!(notes(noted), [format!("noted in {name}")], "{name}");
        assert_eq!(claims.tagged(tag("again").multihash()).expect("tagged"), std::slice::from_ref(noted), "{name}");
    }
    let from = |of: &Link| repo.made_from(of.multihash()).expect("made").into_iter().map(|derive| (derive.from().to_vec(), derive.by().map(str::to_owned))).collect::<Vec<_>>();
    if let Some(made) = expect.get("made") {
        assert_eq!(from(made), [(vec![expect["hello"].clone()], Some("fixture".to_owned()))], "{name}");
    }
    repo.say_made(&expect["hello"], std::slice::from_ref(&expect["tree"]), None).expect("said").expect("a claim");
    assert_eq!(from(&expect["hello"]), [(vec![expect["tree"].clone()], None)], "{name}");
    repo.set_attr(&expect["hello"], Attr::NOTE, Some(Value::Text("later".into()))).expect("said");
    assert_eq!(notes(&expect["hello"]), ["later"], "{name}");
    for _ in 0..2 {
        repo.untag(&expect["tree"], fixture_tag).expect("untag");
        repo.tag(&expect["tree"], fixture_tag).expect("tag");
        assert!(claims.tags(expect["tree"].multihash()).expect("tags").contains(fixture_tag), "{name}");
    }
}

/// Every repo an earlier build made (`scripts/make-repo-fixture.sh`)
/// still opens, upgraded in place, with all it had.
/// A fixture's anchor made public, if it has one, is public, and its pin
/// pins what it says on its device.
fn published_and_pinned(repo: &Catalog, expect: &std::collections::HashMap<String, crate::model::Link>, name: &str) {
    if let (Some(published), Some(shared)) = (expect.get("published"), expect.get("shared")) {
        assert!(repo.public_roots().expect("roots").contains(&(crate::claim::Public::ANNOUNCE.to_owned(), published.clone())), "{name}");
        assert!(repo.is_public(shared).expect("public"), "{name}: what the anchor is");
    }
    if let Some(pinned) = expect.get("pinned") {
        let pins = repo.claims().expect("claims").pins().expect("pins");
        assert!(pins.iter().any(|pin| pin.targets == std::slice::from_ref(&expect["hello"]) && pin.on.len() == 1), "{name}: {pinned} pins what it says on its device");
    }
}

#[test]
fn repos_earlier_builds_made_still_open() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/repos");
    let mut seen = 0;
    for fixture in std::fs::read_dir(&fixtures).expect("fixtures") {
        let fixture = fixture.expect("fixture").path();
        let name = fixture.file_name().expect("name").to_string_lossy().into_owned();
        let expect: std::collections::HashMap<String, crate::model::Link> = std::fs::read_to_string(fixture.join("expect.txt"))
            .expect("expect.txt")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(key, cid)| (key.to_owned(), cid.parse().expect("cid")))
            .collect();
        let scratch = Scratch::new("old-repo");
        let dir = scratch.path().join(&name);
        copy_tree(&fixture, &dir);
        let mut repo = Catalog::open_repo(&dir).unwrap_or_else(|e| panic!("{name}: {e}"));

        let hello = repo.get_block(&expect["hello"]).expect("get").unwrap_or_else(|| panic!("{name}: hello"));
        assert!(String::from_utf8_lossy(hello.data()).starts_with("hello from "), "{name}");
        let big = repo.get_block(&expect["big"]).expect("get").unwrap_or_else(|| panic!("{name}: big, in the shards"));
        assert_eq!(big.data().len(), 100_000, "{name}");
        let tree = crate::export::list(&repo, &expect["tree"]).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(tree.iter().map(|entry| entry.name.as_slice()).collect::<Vec<_>>(), [b"hello.txt".as_slice(), b"sub"], "{name}");

        let claims = repo.claims().expect("claims");
        assert!(claims.kept(expect["tree"].multihash()).expect("kept"), "{name}: what hk add kept");
        let fixture_tag = crate::claim::tag("fixture").expect("tag");
        assert_eq!(claims.tagged(fixture_tag.multihash()).expect("tagged"), [expect["hello"].clone()], "{name}");
        assert_eq!(repo.anchor_value(&expect["anchor"]).expect("value").as_ref(), Some(&expect["tree"]), "{name}");
        assert_eq!(repo.root_anchor().expect("root").as_ref(), Some(&expect["root"]), "{name}: the same root, from the same key");
        assert_eq!(repo.anchor_value(&expect["root"]).expect("value").as_ref(), Some(&expect["top"]), "{name}");
        assert!(!repo.backrefs(expect["anchor"].multihash()).expect("backrefs").is_empty(), "{name}: the root's mount point links to the anchor it mounts");
        if let Some(copied) = expect.get("copied") {
            assert_eq!(repo.copies_wanted(copied.multihash(), 2).expect("copies"), Some(1), "{name}: as its nearest keep says");
        }
        if let Some(git) = expect.get("git") {
            // A commit, its tree and its parents' trees and blobs, some as deltas
            let mut stack = vec![git.clone()];
            let mut seen_objects = 0;
            while let Some(link) = stack.pop() {
                let block = repo.get_block(&link).expect("get").unwrap_or_else(|| panic!("{name}: git object {link}"));
                stack.extend(crate::git::links(block.data()).expect("links"));
                seen_objects += 1;
            }
            assert_eq!(seen_objects, 9, "{name}: three commits, trees and blobs");
            assert!(repo.claims().expect("claims").kept(git.multihash()).expect("kept"), "{name}: what the refs name");
        }

        if let Some(viewed) = expect.get("viewed") {
            assert_eq!(repo.anchor_value(viewed).expect("value").as_ref(), Some(&expect["tree"]), "{name}: the owner's view of their own anchor is it");
        }
        if let Some(lost) = expect.get("lost") {
            assert!(repo.lost_at(lost).expect("lost").is_some(), "{name}: reported lost");
            assert_eq!(repo.lost_blocks().expect("list").len(), 1, "{name}");
        }
        if let Some(served) = expect.get("served") {
            let serving = repo.serving(served).expect("serving").unwrap_or_else(|| panic!("{name}: served"));
            assert_eq!((serving.service(), serving.persist()), ("fixture", true), "{name}");
        }
        if let (Some(same), Some(rechunked)) = (expect.get("same"), expect.get("rechunked")) {
            assert_eq!(repo.same_as(same).expect("same as"), [(Some(crate::same::UNIXFS.to_owned()), vec![rechunked.clone()])], "{name}");
        }
        fixture_says(&repo, &name, &expect, &fixture_tag);
        // And older ones can say what's the same now
        let cbor = block(DAG_CBOR_CODEC, &crate::dagcbor::to_vec(&crate::model::Ipld::String(name.clone())).expect("cbor"));
        let json = block(crate::cid::DAG_JSON_CODEC, &crate::dagjson::to_vec(&crate::model::Ipld::String(name.clone())).expect("json"));
        for b in [&cbor, &json] {
            repo.put_block(b, CidVersion::V1).expect("put");
        }
        let (cbor, json): (Link, Link) = (cbor.cid().clone().into(), json.cid().clone().into());
        repo.say_same(&[cbor.clone(), json.clone()], None).expect("the same");
        assert_eq!(repo.same_as(&cbor).expect("same as"), [(None, vec![json])], "{name}");
        // And older ones can be served now
        repo.serve_anchor(&expect["anchor"], b"node", "later", false).expect("serve");
        assert_eq!(repo.serving(&expect["anchor"]).expect("serving").map(|serve| serve.service().to_owned()).as_deref(), Some("later"), "{name}");
        if let Some(public) = expect.get("public") {
            assert!(repo.public_roots().expect("roots").contains(&(crate::claim::Public::SERVE.to_owned(), public.clone())), "{name}");
            assert!(repo.is_public(&expect["hello"]).expect("public"), "{name}: what it links to");
        }
        published_and_pinned(&repo, &expect, &name);
        if let Some(named) = expect.get("named") {
            let block = repo.get_block(named).expect("get").unwrap_or_else(|| panic!("{name}: the name"));
            let Some(crate::claim::Claim::Name(claim)) = crate::claim::Claim::parse(block.data()) else { panic!("{name}: a name claim") };
            let names = repo.device_names().expect("names");
            assert!(claim.target().iter().any(|key| names.contains(&(key.clone(), "fixture-third".to_owned()))), "{name}: {names:?}");
            assert_eq!(names.len(), 2, "{name}: this device, and the other");
        }
        // And older ones can say what's fetched from Amino may be shared
        repo.share_fetched(std::slice::from_ref(&expect["hello"])).expect("share");
        assert!(repo.shared_fetch(&expect["hello"]).expect("shared"), "{name}");
        assert!(!repo.shared_fetch(&expect["tree"]).expect("shared"), "{name}");
        // And older ones can name devices now
        let device = crate::keys::Key::generate().expect("key").id();
        repo.name_device(&device, "later").expect("name");
        assert!(repo.device_names().expect("names").contains(&(device, "later".to_owned())), "{name}");
        holds_a_first_event_now(&repo, &name);
        // And older ones can make things public now, all they link to
        repo.publish(&expect["tree"], crate::claim::Public::ANNOUNCE).expect("publish");
        assert!(repo.is_public(&expect["big"]).expect("public"), "{name}: what the tree links to, made public after it was here");
        // Older ones can say so now too
        let reported: Link = raw(name.as_bytes()).cid().clone().into();
        repo.report_lost(&reported).expect("report").expect("a claim");
        assert!(repo.lost_at(&reported).expect("lost").is_some(), "{name}");

        // And it takes more as ever
        let added = AnyCid::V1(Importer::default().add_path(&fixture.join("expect.txt"), &mut repo, &mut |_, _| {}).expect("add").expect("root").cid);
        assert!(repo.get_block(&added).expect("get").is_some(), "{name}");
        seen += 1;
    }
    assert!(seen > 0, "no fixtures in {}", fixtures.display());
}

/// A tree of files, imported, as an anchor might be.
fn tree(repo: &mut Catalog, scratch: &Scratch, files: &[(&str, &str)]) -> Link {
    let dir = scratch.path().join(format!("tree-{}", files.iter().map(|(path, data)| format!("{path}={data}")).collect::<Vec<_>>().join(",").replace('/', "_")));
    std::fs::create_dir_all(&dir).expect("mkdir");
    for (path, data) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, data).expect("write");
    }
    AnyCid::V1(Importer::default().add_path(&dir, repo, &mut |_, _| {}).expect("import").expect("root").cid)
}

/// What's in a tree, as (path, contents), in order.
fn files_of(repo: &Catalog, scratch: &Scratch, root: &Link) -> Vec<(String, String)> {
    let out = scratch.path().join(format!("out-{root}"));
    crate::export::get(repo, root, &out).expect("get");
    let mut found = Vec::new();
    let mut dirs = vec![out.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("read") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                found.push((path.strip_prefix(&out).expect("under").display().to_string(), std::fs::read_to_string(&path).expect("read")));
            }
        }
    }
    found.sort();
    found
}

/// A set of an anchor made elsewhere, replacing `prev`, as of `at`.
fn set_after(repo: &Catalog, anchor: &Link, value: &Link, at: u64, prev: Vec<Link>) -> Link {
    let set = crate::claim::Set::new([anchor.clone()], value.clone(), at).expect("set").after(Some(prev));
    repo.put_claim(&Claim::Set(set)).expect("put")
}

#[test]
fn a_forked_anchor_is_its_heads_merged_till_its_set_again() {
    let scratch = Scratch::new("fork");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let files = |list: &[(&str, &str)]| list.iter().map(|(path, data)| ((*path).to_owned(), (*data).to_owned())).collect::<Vec<_>>();
    let anchor = repo.new_anchor().expect("anchor");
    let base = tree(&mut repo, &scratch, &[("a", "1"), ("b", "1"), ("gone", "1"), ("d/x", "1")]);
    let start = set_after(&repo, &anchor, &base, 100, Vec::new());

    // Two devices change it without seeing each other
    let one = tree(&mut repo, &scratch, &[("a", "2"), ("b", "1"), ("c", "new"), ("d/x", "1"), ("d/y", "1")]);
    let two = tree(&mut repo, &scratch, &[("a", "1"), ("b", "2"), ("gone", "changed"), ("d/x", "1"), ("d/z", "1")]);
    let first = set_after(&repo, &anchor, &one, 101, vec![start.clone()]);
    let second = set_after(&repo, &anchor, &two, 102, vec![start]);
    assert_eq!(repo.anchor_heads(&anchor).expect("heads").len(), 2, "forked");
    let merged = repo.anchor_value(&anchor).expect("value").expect("merged");
    assert_eq!(files_of(&repo, &scratch, &merged), files(&[
        ("a", "2"), ("b", "2"), ("c", "new"), ("d/x", "1"), ("d/y", "1"), ("d/z", "1"),
        ("gone", "changed"), // one removed it: a change wins over a removal
    ]), "each side's changes, directories merged within");

    // Changed both ways: the latest by its name, the other beside it,
    // tagged by its set
    let three = tree(&mut repo, &scratch, &[("a", "3"), ("b", "3"), ("gone", "1"), ("d/x", "1")]);
    set_after(&repo, &anchor, &three, 103, vec![first]);
    // What's stored holds the latest of each; each other version's shown
    let stored = repo.anchor_value(&anchor).expect("value").expect("merged");
    let merged = repo.anchor_view(&anchor).expect("view").expect("merged").value;
    assert!(!files_of(&repo, &scratch, &stored).iter().any(|(path, _)| path.contains("conflict")), "not stored");
    let second = second.to_string();
    let tag = second.get(second.len() - 6..).expect("tag");
    assert_eq!(files_of(&repo, &scratch, &merged), files(&[
        ("a", "3"), // unchanged on the other side: no conflict
        ("b", "3"),
        (&format!("b (conflict {tag})"), "2"),
        ("d/x", "1"), ("d/z", "1"),
        // Removed, then put back as it was: a change, even so, and so a
        // conflict with the other side's
        ("gone", "1"), (&format!("gone (conflict {tag})"), "changed"),
    ]));

    // Set again, by anyone, it's whatever that says
    repo.set_anchor(&anchor, &merged).expect("set");
    assert_eq!(repo.anchor_heads(&anchor).expect("heads").len(), 1, "merged");
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(merged));
}

#[test]
fn heads_beside_each_other_and_older_builds_sets() {
    let scratch = Scratch::new("heads");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let old = |repo: &Catalog, anchor: &Link, value: &Link, at: u64| {
        repo.put_claim(&Claim::Set(crate::claim::Set::new([anchor.clone()], value.clone(), at).expect("set"))).expect("put")
    };

    // An older build's sets are a line, by `at`
    let anchor = repo.new_anchor().expect("anchor");
    let (earlier, later) = (tree(&mut repo, &scratch, &[("x", "1")]), tree(&mut repo, &scratch, &[("y", "1")]));
    old(&repo, &anchor, &later, 200);
    old(&repo, &anchor, &earlier, 100);
    assert_eq!(repo.anchor_heads(&anchor).expect("heads").len(), 1);
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(later));
    // ...which a set after it replaces, as it names the head
    repo.set_anchor(&anchor, &earlier).expect("set");
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(earlier.clone()));

    // What a joining repo named, beside what the mesh names: no common
    // ancestor, so every name is a change, and the same name both ways a
    // conflict
    let root = repo.new_anchor().expect("anchor");
    let mesh = tree(&mut repo, &scratch, &[("wiki", "theirs"), ("photos", "1")]);
    let mine = tree(&mut repo, &scratch, &[("wiki", "mine"), ("notes", "1")]);
    repo.set_anchor(&root, &mesh).expect("set");
    let beside = repo.set_anchor_beside(&root, &mine).expect("set");
    assert_eq!(repo.anchor_heads(&root).expect("heads").len(), 2);
    let merged = repo.anchor_view(&root).expect("view").expect("merged").value;
    let got = files_of(&repo, &scratch, &merged);
    let (latest, other) = if repo.anchor_heads(&root).expect("heads").last().map(|(set, _, _)| set) == Some(&beside) { ("mine", "theirs") } else { ("theirs", "mine") };
    assert_eq!(got.len(), 4, "{got:?}");
    assert!(got.contains(&("notes".to_owned(), "1".to_owned())) && got.contains(&("photos".to_owned(), "1".to_owned())));
    assert!(got.contains(&("wiki".to_owned(), latest.to_owned())), "{got:?}");
    assert!(got.iter().any(|(path, data)| path.starts_with("wiki (conflict ") && data == other), "{got:?}");

    // An older build's set after a fork replaces it all, as it would have
    old(&repo, &root, &earlier, u64::MAX >> 2);
    assert_eq!(repo.anchor_value(&root).expect("value"), Some(earlier));

    // A file anchor forked: the latest change
    let file = repo.new_anchor().expect("anchor");
    let (first, second, third) = (raw(b"a"), raw(b"b"), raw(b"c"));
    for block in [&first, &second, &third] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    let start = set_after(&repo, &file, &link(&first), 300, Vec::new());
    set_after(&repo, &file, &link(&third), 302, vec![start.clone()]);
    set_after(&repo, &file, &link(&second), 301, vec![start]);
    assert_eq!(repo.anchor_value(&file).expect("value"), Some(link(&third)));
}

#[test]
fn what_a_joining_repo_named_joins_what_its_user_names() {
    let scratch = Scratch::new("join-root");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let device = repo.signer().expect("signer").id();
    let mine = tree(&mut repo, &scratch, &[("wiki", "mine")]);
    let theirs = tree(&mut repo, &scratch, &[("photos", "theirs")]);
    let before = repo.root_anchor().expect("root").expect("root");
    repo.set_anchor(&before, &mine).expect("set");

    // The user's root names photos already, as its other devices said
    let user = crate::keys::Key::generate().expect("key");
    let root = crate::claim::root_anchor(&user.id()).expect("root");
    repo.join_user(&user.id()).expect("join");
    repo.certify(&user, &device).expect("certify");
    repo.set_anchor_beside(&root, &theirs).expect("set");
    assert_eq!(repo.root_anchor().expect("root"), Some(root.clone()));
    let merged = repo.anchor_value(&root).expect("value").expect("merged");
    assert_eq!(
        files_of(&repo, &scratch, &merged),
        [("photos".to_owned(), "theirs".to_owned()), ("wiki".to_owned(), "mine".to_owned())],
        "both, neither replacing the other"
    );
}

/// A set's `wrote` is kept with it, so it's the same claim read back.
#[test]
fn what_a_set_wrote_is_kept_with_it() {
    let scratch = Scratch::new("set-wrote");
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let anchor = repo.new_anchor().expect("anchor");
    let value = link(&raw(b"v"));
    repo.put_block(&raw(b"v"), CidVersion::V1).expect("put");
    let set = repo.set_anchor_wrote(&anchor, &value, &[], &[vec![b"a".to_vec(), b"page".to_vec()]]).expect("set");
    let read = repo.claim_at(set.multihash()).expect("read").expect("there");
    assert_eq!(read.cid(), set, "the same claim");
    let Claim::Set(read) = read else { panic!("a set") };
    assert_eq!(read.written(), [b"a/page".to_vec()]);
}

/// A mesh's grants, made by its founder's root and devices, work out the
/// same on a machine they're sent to with what makes them count: a user
/// and a machine recognized, and a grant by a device no one certified
/// counting for no one.
#[test]
fn grants_count_where_theyre_sent_with_their_certificates() {
    use crate::grants::{MACHINE, USER};
    let scratch = Scratch::new("grants");
    let here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let root = here.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = here.found_grants(&root).expect("found");
    let user = here.user().expect("user").expect("a user");
    let (ezra, machine) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
    let recognized = here.grant(&genesis, &[ezra.id()], &[USER.to_owned()], &[]).expect("grant");
    here.grant(&genesis, &[machine.id()], &[MACHINE.to_owned()], &[]).expect("grant");
    let state = here.grant_state(&genesis).expect("state").expect("a mesh");
    assert_eq!(state.founder(), &user, "the user the root speaks for");
    assert!(state.counts(&recognized) && state.holds(&ezra.id(), USER) && state.holds(&machine.id(), MACHINE));
    assert_eq!(state.heads().len(), 1, "each after the last");

    // Elsewhere, by what's sent: grants, signs, and certificates
    let grants: Vec<Link> = state.grants().cloned().collect();
    let blocks = here.grant_blocks(&grants, &[]).expect("blocks");
    let there = Catalog::open_repo(&scratch.path().join("there")).expect("catalog");
    for (cid, data) in &blocks {
        let claim = crate::claim::Claim::parse(data).expect("a claim");
        assert_eq!(&claim.cid(), cid);
        there.put_block(&claim.block(), CidVersion::V1).expect("put");
    }
    let state = there.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.holds(&ezra.id(), USER) && state.holds(&machine.id(), MACHINE));

    // A user can't grant what they don't hold, nor a stranger's device at all
    let mut ezras = Catalog::open_repo(&scratch.path().join("ezra")).expect("catalog");
    ezras.set_signer(ezra.clone()).expect("signer");
    for (cid, data) in &blocks {
        let _ = cid;
        ezras.put_block(&crate::claim::Claim::parse(data).expect("claim").block(), CidVersion::V1).expect("put");
    }
    ezras.set_user(&ezra.id()).expect("user");
    assert!(ezras.grant(&genesis, &[machine.id()], &[], &[MACHINE.to_owned()]).is_err());
    let forged = crate::claim::Grant::new([ezra.id()], None, ["/mesh".to_owned()], [], [], state.heads()).expect("grant");
    let forged = ezras.put_claim(&crate::claim::Claim::Grant(forged)).expect("put");
    let state = ezras.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(!state.counts(&forged) && !state.holds(&ezra.id(), MACHINE));
}

/// Revoking a device that made grants: those it signed up to the sign
/// trusted still count, signed again; those after don't, however they
/// name what came before. What's sent of the grants changes with it, so
/// a machine which had them all learns of the revocation.
#[test]
fn revoking_a_device_keeps_the_grants_it_made_before_the_cutoff() {
    use crate::grants::{MACHINE, USER};
    let scratch = Scratch::new("grants-revoked");
    let here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let root = here.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = here.found_grants(&root).expect("found");
    let old = crate::keys::Key::generate().expect("key");
    here.certify(&root, &old.id()).expect("certify");
    let (ezra, machine) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
    let mut last = None;
    let mut made = Vec::new();
    for (who, command) in [(&ezra, USER), (&machine, MACHINE)] {
        let heads = here.grant_state(&genesis).expect("state").expect("a mesh").heads();
        let grant = Claim::Grant(crate::claim::Grant::new([who.id()], None, [command.to_owned()], [], [], heads).expect("grant"));
        here.put_block(&grant.block(), CidVersion::V1).expect("put");
        let sign = Claim::Sign(crate::claim::Sign::new(&old, [grant.cid()], last.clone(), 1).expect("sign"));
        here.put_block(&sign.block(), CidVersion::V1).expect("put");
        last = Some(sign.cid());
        made.push((grant.cid(), sign.cid()));
    }
    let [(recognized, first), (admitted, _)] = made.as_slice() else { panic!("two grants made") };
    let state = here.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.counts(recognized) && state.counts(admitted));
    let sent = |grants: &[Link]| here.grant_blocks(grants, &[]).expect("blocks");
    let grants: Vec<Link> = state.grants().cloned().collect();
    let before = sent(&grants);
    let there = Catalog::open_repo(&scratch.path().join("there")).expect("catalog");
    let take = |blocks: &[(Link, Vec<u8>)]| {
        for (_, data) in blocks {
            there.put_block(&Claim::parse(data).expect("a claim").block(), CidVersion::V1).expect("put");
        }
    };
    take(&before);
    assert!(there.grant_state(&genesis).expect("state").expect("a mesh").holds(&machine.id(), MACHINE));

    // Revoked, trusting its first sign: the second grant goes
    assert_eq!(here.revoke_trusting(&root, &old.id(), std::slice::from_ref(first)).expect("revoke"), 1);
    let state = here.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.counts(recognized) && state.holds(&ezra.id(), USER));
    assert!(!state.counts(admitted) && !state.holds(&machine.id(), MACHINE));
    let after = sent(&grants);
    let cids = |blocks: &[(Link, Vec<u8>)]| blocks.iter().map(|(cid, _)| cid.clone()).collect::<Vec<_>>();
    assert_ne!(cids(&before), cids(&after), "the revocation and signing again are sent");
    take(&after);
    let state = there.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.holds(&ezra.id(), USER) && !state.holds(&machine.id(), MACHINE));
}

/// Every user of the mesh has their devices worked out on every machine,
/// whether it hosts them or not, by their certificates and revocations
/// going with the grants: so what they sign for another's view can be
/// told to be theirs anywhere.
#[test]
fn a_mesh_users_devices_are_known_where_they_have_no_account() {
    use crate::grants::USER;
    let scratch = Scratch::new("grants-devices");
    let here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let root = here.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = here.found_grants(&root).expect("found");
    let user = here.user().expect("user").expect("a user");
    let [ezra, phone, lost] = [(); 3].map(|()| crate::keys::Key::generate().expect("key"));
    here.grant(&genesis, &[ezra.id()], &[USER.to_owned()], &[]).expect("grant");
    here.certify(&ezra, &phone.id()).expect("certify");
    here.certify(&ezra, &lost.id()).expect("certify");
    here.revoke(&ezra, &lost.id(), None).expect("revoke");
    let state = here.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.users().contains(&ezra.id()) && state.users().contains(&user));
    let grants: Vec<Link> = state.grants().cloned().collect();

    let there = |name: &str, users: &[Link]| {
        let there = Catalog::open_repo(&scratch.path().join(name)).expect("catalog");
        for (_, data) in here.grant_blocks(&grants, users).expect("blocks") {
            there.put_block(&Claim::parse(&data).expect("a claim").block(), CidVersion::V1).expect("put");
        }
        there.refresh_access(&genesis).expect("access");
        let claims = there.claims().expect("claims");
        claims.act_as(None);
        (claims.authorized(&phone.id()).expect("authorized"), claims.authorized(&lost.id()).expect("authorized"))
    };
    assert_eq!(there("told", &state.users()), (true, false), "the phone's ezra's, the lost one revoked");
    assert_eq!(there("untold", &[]), (false, false), "nothing says whose the phone is");
}

/// A serve claim counts as a set of its anchor would: the latest of the
/// owner's wins, a tomb withdraws it, and one by a user who may not set the
/// anchor counts for no one but them.
#[test]
fn an_anchor_is_served_as_it_may_be_set() {
    use crate::grants::USER;
    let scratch = Scratch::new("anchor-served");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let root = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = repo.found_grants(&root).expect("found");
    let (owner, me) = (repo.signer().expect("signer").clone(), repo.uid());
    let bob = me.wrapping_add(1);
    let (bobs, bob_root) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
    repo.certify(&bob_root, &bobs.id()).expect("certify");
    repo.grant(&genesis, &[bob_root.id()], &[USER.to_owned()], &[]).expect("grant");

    let anchor = repo.new_anchor().expect("anchor");
    assert_eq!(repo.serving(&anchor).expect("serving"), None);
    repo.serve_anchor(&anchor, b"node-a", "notes", false).expect("serve");
    repo.serve_anchor(&anchor, b"node-b", "notes", true).expect("serve");
    let serving = repo.serving(&anchor).expect("serving").expect("served");
    assert_eq!((serving.node(), serving.service(), serving.persist()), (b"node-b".as_slice(), "notes", true), "the latest");

    // Bob, who may not set the owner's anchor, can't make it served there
    repo.act_for(bob, bobs).expect("act");
    repo.set_user(&bob_root.id()).expect("user");
    let view = crate::claim::view(&anchor, &root.id()).expect("view");
    assert!(repo.serve_anchor(&view, b"bobs", "evil", false).is_err());
    let forged = crate::claim::Serve::new(anchor.clone(), b"bobs".to_vec(), "evil".into(), false, u64::MAX >> 1).expect("serve").for_view(Some(root.id()));
    repo.put_claim(&Claim::Serve(forged)).expect("put");
    repo.act_for(me, owner).expect("act");
    assert_eq!(repo.serving(&anchor).expect("serving").map(|serve| serve.service().to_owned()).as_deref(), Some("notes"), "bob's doesn't count");

    // Withdrawn, every binding that counts goes
    assert_eq!(repo.unserve_anchor(&anchor).expect("unserve").len(), 2);
    assert_eq!(repo.serving(&anchor).expect("serving"), None);
}

/// Two users sharing a repo, one letting the other see, then set, their
/// view of an anchor: what's set for them counts in their view, the
/// other's own view of the anchor is apart, and taking write away keeps
/// what stands, and nothing after.
#[test]
fn a_user_lets_another_read_then_write_their_view_of_an_anchor() {
    use crate::grants::{READ, USER, WRITE};
    let scratch = Scratch::new("anchor-shared");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let root = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = repo.found_grants(&root).expect("found");
    let user = repo.user().expect("user").expect("a user");
    let (owner, me) = (repo.signer().expect("signer").clone(), repo.uid());
    let bob = me.wrapping_add(1);
    let (bobs, bob_root) = (crate::keys::Key::generate().expect("key"), crate::keys::Key::generate().expect("key"));
    repo.certify(&bob_root, &bobs.id()).expect("certify");
    repo.grant(&genesis, &[bob_root.id()], &[USER.to_owned()], &[]).expect("grant");
    let as_bob = |repo: &mut Catalog| {
        repo.act_for(bob, bobs.clone()).expect("act");
        repo.set_user(&bob_root.id()).expect("user");
    };
    let as_owner = |repo: &mut Catalog| repo.act_for(me, owner.clone()).expect("act");

    let (one, two, three) = (raw(b"one"), raw(b"two"), raw(b"three"));
    for block in [&one, &two, &three] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    let anchor = repo.new_anchor().expect("anchor");
    repo.set_anchor(&anchor, &link(&one)).expect("set");
    let view = crate::claim::view(&anchor, &user).expect("view");
    assert_eq!(repo.anchor_value(&view).expect("value"), Some(link(&one)), "a user's view of their own anchor is it");

    as_bob(&mut repo);
    assert_eq!(repo.anchor_value(&view).expect("value"), None, "not shared yet");
    assert!(!repo.may_read(&view).expect("may"));
    as_owner(&mut repo);
    repo.grant_on(&genesis, &anchor, &[bob_root.id()], &[READ.to_owned()], &[], &[]).expect("grant");
    as_bob(&mut repo);
    assert_eq!(repo.anchor_value(&view).expect("value"), Some(link(&one)));
    assert_eq!(repo.anchor_value(&anchor).expect("value"), None, "bob's own view of the anchor is apart");
    assert!(!repo.may_write(&view).expect("may") && repo.set_anchor(&view, &link(&two)).is_err(), "read, not write");

    // What a mount point of bob's to the view reaches is bob's, kept
    let t = scratch.path().join("t");
    std::fs::create_dir_all(&t).expect("mkdir");
    std::os::unix::fs::symlink(format!("/anchors/{view}"), t.join("shared")).expect("symlink");
    let top = AnyCid::V1(Importer::default().add_path(&t, &mut repo, &mut |_, _| {}).expect("import").expect("top").cid);
    repo.keep(&top).expect("keep");
    repo.db.conn().execute("UPDATE holdings SET since = 0", []).expect("age");
    assert!(repo.visible(one.cid().multihash()).expect("visible"), "through the view");
    assert!(repo.kept_under(one.cid().multihash()).expect("kept"));

    as_owner(&mut repo);
    repo.grant_on(&genesis, &anchor, &[bob_root.id()], &[WRITE.to_owned()], &[], &[]).expect("grant");
    as_bob(&mut repo);
    let set = repo.set_anchor(&view, &link(&two)).expect("set");
    assert_eq!(repo.anchor_value(&view).expect("value"), Some(link(&two)));
    assert_eq!(repo.anchor_value(&anchor).expect("value"), None, "a set for the owner's view isn't bob's own");
    as_owner(&mut repo);
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(link(&two)), "bob's set counts in the owner's view");
    assert_eq!(repo.latest_sets_by(&anchor, &bob_root.id()).expect("latest"), std::slice::from_ref(&set));

    // Write taken away: bob's set stands, and nothing after
    repo.grant_on(&genesis, &anchor, &[bob_root.id()], &[], &[WRITE.to_owned()], std::slice::from_ref(&set)).expect("grant");
    as_bob(&mut repo);
    assert!(repo.set_anchor(&view, &link(&three)).is_err());
    let late = crate::claim::Set::new([anchor.clone()], link(&three), 4_000_000_000).expect("set").after(Some(vec![set])).for_view(Some(user));
    repo.put_claim(&Claim::Set(late)).expect("put");
    assert_eq!(repo.anchor_value(&view).expect("value"), Some(link(&two)));
    as_owner(&mut repo);
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(link(&two)));

    // Read taken away: bob sees nothing of it
    repo.grant_on(&genesis, &anchor, &[bob_root.id()], &[], &[READ.to_owned()], &[]).expect("grant");
    as_bob(&mut repo);
    assert_eq!(repo.anchor_value(&view).expect("value"), None);
}

/// A machine serving a user of the mesh it doesn't host, as a guest, lets
/// them see what's shared with them and nothing else: the sets of a view
/// they may read and what those reach, with the sets' signatures, and the
/// sets made for their own views.
#[test]
fn a_guest_sees_only_whats_shared_with_them() {
    use crate::grants::{READ, USER};
    let scratch = Scratch::new("guest");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let root = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = repo.found_grants(&root).expect("found");
    let ezra = crate::keys::Key::generate().expect("key");
    repo.grant(&genesis, &[ezra.id()], &[USER.to_owned()], &[]).expect("grant");
    repo.refresh_access(&genesis).expect("access");

    let dir = scratch.path().join("shared");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("note"), b"a note to share").expect("write");
    let shared = AnyCid::V1(Importer::default().add_path(&dir, &mut repo, &mut |_, _| {}).expect("import").expect("top").cid);
    let note = AnyCid::V1(Importer::default().add_path(&dir.join("note"), &mut repo, &mut |_, _| {}).expect("import").expect("top").cid);
    let (private, theirs) = (raw(b"not shared"), raw(b"for ezra"));
    repo.put_block(&private, CidVersion::V1).expect("put");
    repo.put_block(&theirs, CidVersion::V1).expect("put");
    let anchor = repo.new_anchor().expect("anchor");
    let set = repo.set_anchor(&anchor, &shared).expect("set");
    let other = repo.new_anchor().expect("anchor");
    let unshared = repo.set_anchor(&other, &link(&private)).expect("set");
    // What the owner set for ezra's own view of an anchor, as if let
    let for_ezra = crate::claim::Set::new([other], link(&theirs), 4_000_000_000).expect("set").for_view(Some(ezra.id()));
    let for_ezra = repo.put_claim(&Claim::Set(for_ezra)).expect("put");

    let sees = |repo: &mut Catalog, cid: &Link| repo.as_guest(&ezra.id(), |repo| repo.visible(cid.multihash()).expect("visible")).expect("guest");
    assert!(!sees(&mut repo, &set), "not shared yet");
    assert!(sees(&mut repo, &for_ezra) && sees(&mut repo, &link(&theirs)), "what's for ezra's own view");
    repo.grant_on(&genesis, &anchor, &[ezra.id()], &[READ.to_owned()], &[], &[]).expect("grant");
    for cid in [&set, &shared, &note] {
        assert!(sees(&mut repo, cid), "{cid} is shared");
    }
    for cid in [&unshared, &link(&private)] {
        assert!(!sees(&mut repo, cid), "{cid} isn't");
    }
    let listed = repo.guest_claims(&ezra.id()).expect("claims");
    assert!(listed.contains(&set) && listed.contains(&for_ezra) && !listed.contains(&unshared));
    let signs: Vec<&Link> = listed.iter().filter(|cid| matches!(repo.claim_at(cid.multihash()), Ok(Some(Claim::Sign(_))))).collect();
    assert!(!signs.is_empty(), "with their signatures");
    assert!(signs.iter().all(|sign| sees(&mut repo, sign)));
    assert!(repo.visible(private.cid().multihash()).expect("visible"), "the owner's as before");
}

/// A visitor, a key no grant of the mesh names, writing an owner's view of
/// an anchor: its sets, signed by its own key, count there while it holds
/// write, and once that's taken away, those that stood do and no later.
#[test]
fn a_visitors_own_sets_count_while_it_may_write() {
    use crate::grants::{READ, WRITE};
    let scratch = Scratch::new("visitor-writes");
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("open");
    let root = repo.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = repo.found_grants(&root).expect("found");
    let user = repo.user().expect("user").expect("a user");
    let visitor = crate::keys::Key::generate().expect("key");
    let (one, two, three) = (raw(b"one"), raw(b"two"), raw(b"three"));
    for block in [&one, &two, &three] {
        repo.put_block(block, CidVersion::V1).expect("put");
    }
    let anchor = repo.new_anchor().expect("anchor");
    let first = repo.set_anchor(&anchor, &link(&one)).expect("set");
    let mut last_sign = None;
    let mut visitor_sets = |value: &Block, prev: Vec<Link>, at: u64| {
        let set = Claim::Set(crate::claim::Set::new([anchor.clone()], link(value), at).expect("set").after(Some(prev)).for_view(Some(user.clone())));
        let sign = Claim::Sign(crate::claim::Sign::new(&visitor, [set.cid()], last_sign.clone(), at).expect("sign"));
        repo.put_block(&set.block(), CidVersion::V1).expect("put");
        repo.put_block(&sign.block(), CidVersion::V1).expect("put");
        last_sign = Some(sign.cid());
        set.cid()
    };

    let read_only = visitor_sets(&two, vec![first], 4_000_000_000);
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(link(&one)), "not let write");
    repo.grant_on(&genesis, &anchor, &[visitor.id()], &[READ.to_owned()], &[], &[]).expect("grant");
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(link(&one)), "let read, not write");
    repo.grant_on(&genesis, &anchor, &[visitor.id()], &[WRITE.to_owned()], &[], &[]).expect("grant");
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(link(&two)), "let write, what it set counts");
    assert_eq!(repo.latest_sets_by(&anchor, &visitor.id()).expect("latest"), std::slice::from_ref(&read_only));

    // Write taken away: what stood stands, and nothing after
    repo.grant_on(&genesis, &anchor, &[visitor.id()], &[], &[WRITE.to_owned()], std::slice::from_ref(&read_only)).expect("grant");
    visitor_sets(&three, vec![read_only], 4_000_000_001);
    assert_eq!(repo.anchor_value(&anchor).expect("value"), Some(link(&two)));
}

/// A same claim is said only once its targets are checked to be the same,
/// through its lens: a file however it's chunked, laid out or hashed,
/// beside its whole multihash, which needn't be here; a directory basic or
/// a HAMT; a value in dag-cbor or dag-json. Claims of a lens join, and a
/// tomb takes one back.
#[test]
fn what_is_said_to_be_the_same_is_checked_through_its_lens_and_joins() {
    use crate::model::Ipld;
    use crate::same::UNIXFS;
    let mut repo = router();
    let link = |cid: Cidv1| -> Link { cid.into() };
    let data: Vec<u8> = (0..5000u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
    let file = |repo: &mut Catalog, data: &[u8], chunk_size: usize, width: usize| {
        let importer = Importer { chunk_size, layout: BalancedLayout { width }, ..Importer::default() };
        link(importer.add_file(data, repo).expect("add").cid)
    };
    let (narrow, wide) = (file(&mut repo, &data, 64, 3), file(&mut repo, &data, 1000, 8));
    assert_ne!(narrow, wide);
    // Never put: a kept file's whole multihash, by two hash functions
    let whole = link(raw(&data).cid().clone());
    let sha3 = link(Block::hash(Cidv1Spec::new(RAW_CODEC, MultihashFunc::Sha3_256), data.clone().into()).cid().clone());
    let unixfs = Some(UNIXFS);
    repo.say_same(&[narrow.clone(), wide.clone(), whole.clone(), sha3], unixfs).expect("the same");
    let mut other = data;
    other[4000] ^= 1;
    let changed = file(&mut repo, &other, 64, 3);
    assert!(repo.say_same(&[narrow.clone(), changed.clone()], unixfs).is_err(), "a byte differs");
    assert!(repo.say_same(&[changed.clone(), whole.clone()], unixfs).is_err(), "by its multihash");
    assert!(repo.say_same(&[narrow.clone(), wide.clone()], None).is_err(), "as dag-pb they differ");
    assert!(repo.say_same(&[narrow.clone(), wide.clone()], Some("pixels")).is_err(), "a lens not known");

    // Directories, basic or a HAMT, of the same entries
    let scratch = Scratch::new("same-dirs");
    let dir = scratch.path().join("d");
    std::fs::create_dir(&dir).expect("mkdir");
    for c in 'a'..='z' {
        std::fs::write(dir.join(c.to_string()), c.to_string()).expect("write");
    }
    let tree = |repo: &mut Catalog, threshold: usize| {
        let importer = Importer { directory: DynamicDirectory { threshold, hamt: Hamt { fanout: 8 } }, ..Importer::default() };
        link(importer.add_path(&dir, repo, &mut |_, _| {}).expect("import").expect("root").cid)
    };
    let (basic, sharded) = (tree(&mut repo, usize::MAX), tree(&mut repo, 1));
    assert_ne!(basic, sharded);
    repo.say_same(&[basic.clone(), sharded], unixfs).expect("the same entries");
    assert!(repo.say_same(&[basic.clone(), whole.clone()], unixfs).is_err(), "a directory isn't a file");

    // One value in dag-cbor and dag-json, and bytes as raw or a byte string
    let cbor = block(DAG_CBOR_CODEC, &crate::dagcbor::to_vec(&Ipld::Map([("a".to_owned(), Ipld::Integer(1))].into())).expect("cbor"));
    let json = block(crate::cid::DAG_JSON_CODEC, br#"{"a":1}"#);
    let bytes = block(DAG_CBOR_CODEC, &crate::dagcbor::to_vec(&Ipld::Bytes(b"hi".to_vec())).expect("cbor"));
    for b in [&cbor, &json, &bytes, &raw(b"hi")] {
        repo.put_block(b, CidVersion::V1).expect("put");
    }
    let cid = |b: &Block| link(b.cid().clone());
    repo.say_same(&[cid(&cbor), cid(&json)], None).expect("one value");
    repo.say_same(&[cid(&bytes), cid(&raw(b"hi"))], None).expect("bytes");
    // dag-pb's is a value like any: a directory's node said in dag-cbor
    let node = crate::model::decode(crate::cid::DAG_PB_CODEC, &crate::export::Fetch::fetch(&repo, &basic).expect("here")).expect("dag-pb");
    let said = block(DAG_CBOR_CODEC, &crate::dagcbor::to_vec(&node).expect("cbor"));
    repo.put_block(&said, CidVersion::V1).expect("put");
    repo.say_same(&[basic, cid(&said)], None).expect("one node");
    assert!(repo.say_same(&[cid(&cbor), cid(&bytes)], None).is_err());

    // Joined: whatever's the same as what's the same, through that lens alone
    let rechunked = file(&mut repo, &other, 1000, 8);
    repo.say_same(&[changed.clone(), rechunked], unixfs).expect("the same");
    let lenses = |cid: &Link| repo.same_as(cid).expect("same as");
    assert_eq!(lenses(&cid(&json)), [(None, vec![cid(&cbor)])]);
    let [(lens, same)] = lenses(&wide).try_into().expect("one lens");
    assert_eq!(lens.as_deref(), unixfs);
    assert_eq!(same.len(), 3, "{same:?}");
    assert!(same.contains(&narrow) && same.contains(&whole) && !same.contains(&changed));
    // Taken back
    assert_eq!(repo.unsay_same(&narrow, &wide, unixfs).expect("unsay").len(), 1);
    assert!(lenses(&wide).is_empty());
    assert!(repo.unsay_same(&narrow, &wide, unixfs).expect("unsay").is_empty());
}

/// A whole file's CID that isn't here, nor said here to be the same as
/// anything, is asked of a node: members send the same claims saying what
/// it's the same as, and the layout's read. Only a claim signed by a key
/// that counts here is followed.
#[test]
fn a_whole_cid_is_read_through_a_layout_members_say_it_is_the_same_as() {
    use crate::same::UNIXFS;
    use std::sync::{Arc, Mutex};
    let scratch = Scratch::new("same-fetched");
    let mut here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let user = here.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    // The user, and the certificates saying this device is theirs
    let keys: Vec<Block> = here.keys().expect("keys")
        .into_iter()
        .map(|key| here.get_block(&here.cid_of(key.as_ref()).expect("cid").expect("cid")).expect("get").expect("block"))
        .chain(here.claims().expect("claims").dissolved().expect("dissolved").iter().map(Claim::block))
        .collect();
    let data: Vec<u8> = (0..5000u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
    let importer = Importer { chunk_size: 1000, ..Importer::default() };
    let layout: Link = importer.add_file(data.as_slice(), &mut here).expect("add").cid.into();
    let whole: Link = raw(&data).cid().clone().into();
    here.say_same(&[layout.clone(), whole.clone()], Some(UNIXFS)).expect("the same");
    let said = here.saying_same_file(&whole).expect("said");
    assert_eq!(said.len(), 1, "{said:?}");
    let unsaid: Link = raw(b"unsaid").cid().clone().into();
    assert!(here.saying_same_file(&unsaid).expect("said").is_empty());

    // What members would send: the claim, its signatures, and the layout's
    // blocks
    let signed = |repo: &Catalog, claim: &Link| -> Vec<Block> {
        let mut blocks = vec![repo.get_block(claim).expect("get").expect("claim")];
        for about in repo.backrefs(claim.multihash()).expect("backrefs") {
            let cid = repo.cid_of(about.as_ref()).expect("cid").expect("cid");
            blocks.push(repo.get_block(&cid).expect("get").expect("signature"));
        }
        assert!(blocks.len() > 1, "signed");
        blocks
    };
    let mut blocks = Vec::new();
    let mut queue = vec![layout.clone()];
    while let Some(cid) = queue.pop() {
        let block = here.get_block(&cid).expect("get").expect("block");
        queue.extend(crate::links::links(cid.codec(), block.data()).expect("links"));
        blocks.push(block);
    }
    let sent: Vec<Block> = signed(&here, &said[0].cid().clone().into()).into_iter().chain(blocks.iter().cloned()).collect();
    let member = |name: &str, user: &crate::keys::Key, sent: Vec<Block>| {
        let dir = scratch.path().join(name);
        let repo = Catalog::open_repo(&dir).expect("catalog");
        repo.set_user(&user.id()).expect("user");
        for key in &keys {
            repo.put_block(key, CidVersion::V1).expect("put");
        }
        drop(repo);
        let mut repo = Catalog::open_repo(&dir).expect("catalog");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asks = Arc::clone(&asked);
        repo.fetch_through(Arc::new(move |cids: &[Link]| {
            asks.lock().expect("lock").extend_from_slice(cids);
            let node = Catalog::open_repo(&dir).expect("catalog");
            for block in &sent {
                node.put_block(block, CidVersion::V1).expect("put");
            }
            true
        }));
        (repo, asked)
    };

    let (there, asked) = member("there", &user, sent);
    assert_eq!(crate::export::Fetch::same_file(&there, &whole).expect("same"), Some(layout.clone()));
    assert_eq!(*asked.lock().expect("lock"), std::slice::from_ref(&whole), "asked for as a block");
    let mut out = Vec::new();
    crate::export::cat(&there, &whole, &mut out).expect("cat");
    assert_eq!(out, data);

    // Said by a stranger, it's kept but not followed
    let stranger = Catalog::open_repo(&scratch.path().join("stranger")).expect("catalog");
    stranger.found_user(b"pass", crate::keys::Cost::NONE).expect("found");
    let theirs = stranger.put_claim(&Claim::Same(crate::claim::Same::new([layout, whole.clone()], Some(UNIXFS.to_owned())).expect("same"))).expect("put");
    let sent: Vec<Block> = signed(&stranger, &theirs).into_iter().chain(blocks).collect();
    let (elsewhere, _) = member("elsewhere", &user, sent);
    let err = crate::export::Fetch::same_file(&elsewhere, &whole).expect_err("not followed");
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}

/// Every block a DAG's made of, by walking it from its root.
fn dag_blocks(repo: &Catalog, root: &Link) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut queue = vec![root.clone()];
    while let Some(cid) = queue.pop() {
        let Some(block) = repo.get_block(&cid).expect("get") else {
            continue;
        };
        queue.extend(crate::links::links(cid.codec(), block.data()).expect("links"));
        blocks.push(block);
    }
    blocks
}

/// What's made public is, and all it links to, wherever it's stored: a
/// kept file's leaves and its whole CID too. Nothing else is. A tomb takes
/// it back, and making it public again counts again.
#[test]
fn what_is_made_public_reaches_all_it_links_to_and_only_that() {
    let scratch = Scratch::new("public");
    let tree = scratch.path().join("tree");
    std::fs::create_dir_all(tree.join("sub")).expect("mkdir");
    let big = content(1000, 3);
    std::fs::write(tree.join("sub/big"), &big).expect("write");
    std::fs::write(tree.join("small"), "small").expect("write");
    let mut router = sharded(&scratch);
    let root: Link = import_copying(&mut router, &tree).cid.into();
    let other: Link = Importer::default().add_file(b"private".as_slice(), &mut router).expect("add").cid.into();
    let cids: Vec<Link> = dag_blocks(&router, &root).iter().map(|block| block.cid().clone().into()).collect();
    assert!(cids.len() > 5, "a DAG of some depth: {}", cids.len());
    assert!(!kept_files(&scratch).is_empty(), "the big file's kept whole");
    let whole: Link = raw(&big).cid().clone().into();
    assert!(!router.is_public(&root).expect("public"), "private till it's said");

    let claim = router.publish(&root, crate::claim::Public::ANNOUNCE).expect("publish");
    for cid in &cids {
        assert!(router.is_public(cid).expect("public"), "{cid}");
    }
    assert!(router.is_public(&whole).expect("public"), "a kept file's whole CID, by its layout");
    assert!(!router.is_public(&other).expect("public"));
    assert_eq!(router.public_roots().expect("roots"), [(crate::claim::Public::ANNOUNCE.to_owned(), root.clone())]);

    // Taken back, and made public again, which takes a new claim
    assert_eq!(router.unpublish(&root).expect("unpublish").len(), 1);
    assert!(cids.iter().all(|cid| !router.is_public(cid).expect("public")), "private again");
    assert!(router.public_roots().expect("roots").is_empty());
    let again = router.publish(&root, crate::claim::Public::SERVE).expect("publish");
    assert_ne!(again, claim);
    assert!(cids.iter().all(|cid| router.is_public(cid).expect("public")), "served");

    // A mode not known makes nothing public
    let pigeons = Claim::Public(crate::claim::Public::new([other.clone()], "pigeons").expect("public"));
    router.put_claim(&pigeons).expect("put");
    assert!(!router.is_public(&other).expect("public"));
}

/// What's made public before its blocks are here is public as they come,
/// in whatever order.
#[test]
fn what_is_made_public_before_it_arrives_is_public_as_it_does() {
    let scratch = Scratch::new("public-later");
    let tree = scratch.path().join("tree");
    std::fs::create_dir_all(tree.join("a/b")).expect("mkdir");
    std::fs::write(tree.join("a/b/deep"), content(3000, 1)).expect("write");
    std::fs::write(tree.join("top"), "top").expect("write");
    let mut there = router();
    let importer = Importer { chunk_size: 500, ..Importer::default() };
    let root: Link = importer.add_path(&tree, &mut there, &mut |_, _| {}).expect("import").expect("root").cid.into();
    let blocks = dag_blocks(&there, &root);
    for (order, blocks) in [("root first", blocks.clone()), ("leaves first", blocks.iter().rev().cloned().collect())] {
        let here = router();
        here.publish(&root, crate::claim::Public::ANNOUNCE).expect("publish");
        for block in &blocks {
            here.put_block(block, CidVersion::V1).expect("put");
        }
        for block in &blocks {
            assert!(here.is_public(&block.cid().clone().into()).expect("public"), "{order}: {}", block.cid());
        }
    }
}

/// Import a tree of files, each named by its path, mount points among them
/// as symlinks to `/anchors/<anchor>`.
fn public_tree(repo: &mut Catalog, scratch: &Scratch, name: &str, files: &[(&str, &str)], mounts: &[(&str, &Link)]) -> Link {
    let dir = scratch.path().join(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    for (path, data) in files {
        std::fs::write(dir.join(path), data).expect("write");
    }
    for (path, anchor) in mounts {
        std::os::unix::fs::symlink(format!("/anchors/{anchor}"), dir.join(path)).expect("symlink");
    }
    Importer::default().add_path(&dir, repo, &mut |_, _| {}).expect("import").expect("root").cid.into()
}

fn file_cid(data: &str) -> Link {
    raw(data.as_bytes()).cid().clone().into()
}

/// A public anchor is public as it is now: what it was isn't, once it's
/// changed. What it mounts is public as that is now, and a change to a
/// mounted anchor walks only its own tree.
#[test]
fn a_public_anchor_is_public_as_it_is_now_with_what_it_mounts() {
    let scratch = Scratch::new("public-anchor");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let (outer, inner) = (repo.new_anchor().expect("anchor"), repo.new_anchor().expect("anchor"));
    let first = public_tree(&mut repo, &scratch, "inner-1", &[("deep", "deep, first")], &[]);
    repo.set_anchor(&inner, &first).expect("set");
    let top = public_tree(&mut repo, &scratch, "outer-1", &[("old", "old file"), ("kept", "kept file")], &[("mounted", &inner)]);
    repo.set_anchor(&outer, &top).expect("set");
    let elsewhere = public_tree(&mut repo, &scratch, "elsewhere", &[("private", "private file")], &[]);
    let public = |repo: &Catalog, data: &str| repo.is_public(&file_cid(data)).expect("public");

    repo.publish(&outer, crate::claim::Public::ANNOUNCE).expect("publish");
    for data in ["old file", "kept file", "deep, first"] {
        assert!(public(&repo, data), "{data}");
    }
    assert!(repo.is_public(&top).expect("public") && repo.is_public(&first).expect("public"));
    assert!(!public(&repo, "private file") && !repo.is_public(&elsewhere).expect("public"));

    // The outer anchor changes: what it was isn't public, what it is is
    let next = public_tree(&mut repo, &scratch, "outer-2", &[("kept", "kept file"), ("new", "new file")], &[("mounted", &inner)]);
    repo.set_anchor(&outer, &next).expect("set");
    assert!(public(&repo, "new file") && public(&repo, "kept file"));
    assert!(!public(&repo, "old file"), "what it was");
    assert!(!repo.is_public(&top).expect("public"));
    assert!(public(&repo, "deep, first"), "still mounted");

    // The mounted anchor changes, and only its own tree's walked again
    let units = |repo: &Catalog| -> Vec<(i64, i64)> {
        repo.db.conn().prepare("SELECT unit, count(*) FROM public_reach GROUP BY unit ORDER BY unit").expect("prepare")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?))).expect("query").collect::<rusqlite::Result<_>>().expect("rows")
    };
    let outer_unit = repo.db.lookup(outer.multihash()).expect("lookup").expect("interned");
    let outer_reach = |repo: &Catalog| units(repo).into_iter().find(|(unit, _)| *unit == outer_unit).expect("outer's unit");
    let before = outer_reach(&repo);
    let second = public_tree(&mut repo, &scratch, "inner-2", &[("deep", "deep, second")], &[]);
    repo.set_anchor(&inner, &second).expect("set");
    assert!(public(&repo, "deep, second") && !public(&repo, "deep, first"));
    assert_eq!(outer_reach(&repo), before, "the outer anchor's own tree is as it was");

    // Taken back, none of it is
    repo.unpublish(&outer).expect("unpublish");
    for data in ["new file", "kept file", "deep, second"] {
        assert!(!public(&repo, data), "{data}");
    }
}

/// An anchor made public before what it's set to is here is public as that
/// arrives; and one set before it's made public is too.
#[test]
fn a_public_anchor_set_to_what_isnt_here_yet_is_public_as_it_comes() {
    let scratch = Scratch::new("public-anchor-later");
    let mut there = Catalog::open_repo(&scratch.path().join("there")).expect("catalog");
    let value = public_tree(&mut there, &scratch, "value", &[("far", "far file"), ("near", "near file")], &[]);
    let blocks = dag_blocks(&there, &value);
    let here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let anchor = here.new_anchor().expect("anchor");
    here.publish(&anchor, crate::claim::Public::SERVE).expect("publish");
    here.set_anchor(&anchor, &value).expect("set");
    for block in &blocks {
        here.put_block(block, CidVersion::V1).expect("put");
    }
    for block in &blocks {
        assert!(here.is_public(&block.cid().clone().into()).expect("public"), "{}", block.cid());
    }
}

/// A public group, as a tag, is public as its members are now: tagged
/// later, it's public; untagged, it isn't.
#[test]
fn a_public_group_is_public_as_its_members_are() {
    let scratch = Scratch::new("public-group");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let (song, poem) = (
        public_tree(&mut repo, &scratch, "song", &[("song", "a song")], &[]),
        public_tree(&mut repo, &scratch, "poem", &[("poem", "a poem")], &[]),
    );
    let shared = crate::claim::tag("shared").expect("tag");
    repo.tag(&song, &shared).expect("tag");
    repo.publish(&shared, crate::claim::Public::ANNOUNCE).expect("publish");
    let public = |repo: &Catalog, data: &str| repo.is_public(&file_cid(data)).expect("public");
    assert!(public(&repo, "a song") && !public(&repo, "a poem"));
    repo.tag(&poem, &shared).expect("tag");
    assert!(public(&repo, "a poem"), "tagged later");
    repo.untag(&song, &shared).expect("untag");
    assert!(!public(&repo, "a song"), "untagged");
    assert!(public(&repo, "a poem"));
}

#[test]
fn a_device_goes_by_the_latest_name_that_counts() {
    let root = crate::keys::Key::generate().expect("key");
    let (router, device) = signed_router(&root);
    let other = crate::keys::Key::generate().expect("key");
    let certificate = router.certify(&root, &other.id()).expect("certify");
    let names = || router.device_names().expect("names");
    let called = |key: &crate::keys::Key| names().into_iter().find(|(named, _)| *named == key.id()).map(|(_, name)| name);
    assert!(names().is_empty(), "nothing's called anything till it's named");
    assert!(router.name_device(&device.id(), "").is_err());
    assert!(router.name_device(&device.id(), "two\nlines").is_err());

    // Named, and its certificate's targeted, so it goes where that does
    let first = router.name_device(&other.id(), "theseus").expect("name");
    let block = router.get_block(&first).expect("get").expect("here");
    let Some(Claim::Name(claim)) = Claim::parse(block.data()) else { panic!("a name claim") };
    assert!(claim.target().contains(&certificate) && claim.target().contains(&other.id()));
    assert_eq!(called(&other).as_deref(), Some("theseus"));

    // Two may go by one name, told apart by key
    router.name_device(&device.id(), "theseus").expect("name");
    assert_eq!((called(&device).as_deref(), called(&other).as_deref()), (Some("theseus"), Some("theseus")));

    // Renamed, the old name's tombed
    router.name_device(&other.id(), "theseus-desk").expect("rename");
    assert_eq!(called(&other).as_deref(), Some("theseus-desk"));
    let claims = router.claims().expect("claims");
    assert_eq!(claims.naming(&other.id()).expect("naming").0.len(), 1, "one name counts");
    assert!(claims.retracted(&first).expect("retracted"));

    // Unnamed, then named again, it's a later time, not the first again
    router.unname_device(&other.id()).expect("unname");
    assert_eq!(called(&other), None);
    let again = router.name_device(&other.id(), "theseus").expect("name");
    assert_ne!(again, first, "a tomb is forever, so it's named a new time");
    assert_eq!(called(&other).as_deref(), Some("theseus"));

    // A stranger's name says nothing
    let stranger = crate::keys::Key::generate().expect("key");
    let theirs = Claim::Name(crate::claim::Name::new([other.id()], "mine now").expect("name").again(99));
    router.put_block(&theirs.block(), CidVersion::V1).expect("put");
    sign(&router, &stranger, &theirs.cid());
    assert_eq!(called(&other).as_deref(), Some("theseus"));

    // Named at once, as two devices might, the least CID wins, wherever
    let n = claims.naming(&device.id()).expect("naming").1.expect("named") + 1;
    let [left, right] = ["left", "right"].map(|name| Claim::Name(crate::claim::Name::new([device.id()], name).expect("name").again(n)));
    for claim in [&left, &right] {
        router.put_block(&claim.block(), CidVersion::V1).expect("put");
        sign(&router, &device, &claim.cid());
    }
    let least = if left.cid().to_bytes() < right.cid().to_bytes() { "left" } else { "right" };
    assert_eq!(called(&device).as_deref(), Some(least));
}

/// The names in a directory, sorted.
fn names_in(catalog: &Catalog, dir: &Link) -> Vec<String> {
    let mut names: Vec<String> = crate::export::list(catalog, dir).expect("list").into_iter().map(|entry| String::from_utf8_lossy(&entry.name).into_owned()).collect();
    names.sort();
    names
}

/// What's named in a directory.
fn entry(catalog: &Catalog, dir: &Link, name: &str) -> Link {
    crate::export::list(catalog, dir).expect("list").into_iter().find(|entry| entry.name == name.as_bytes()).map_or_else(|| panic!("{name}"), |entry| entry.cid)
}

#[test]
fn a_watched_directory_leaves_out_what_its_rules_say() {
    let scratch = Scratch::new("watch-rules");
    let downloads = scratch.path().join("Downloads");
    std::fs::create_dir_all(downloads.join("notes")).expect("mkdir");
    for (path, data) in [
        ("film.mkv", "a film"),
        ("next.mkv.part", "half a film"),
        ("old.bak", "the root's rules skip this"),
        ("notes/.souprules", "*.log skip\nkeep.log include\nbad rule here\n"),
        ("notes/a.log", "skipped by the notes' rules"),
        ("notes/keep.log", "but not this"),
        ("notes/a.txt", "a note"),
    ] {
        std::fs::write(downloads.join(path), data).expect("write");
    }
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    // The root's top has rules of its own
    let top = scratch.path().join("top");
    std::fs::create_dir_all(&top).expect("mkdir");
    std::fs::write(top.join(".souprules"), format!("{}*.bak skip\n", crate::rules::FIRST)).expect("write");
    let top: Link = Importer { hidden: true, ..Importer::default() }.add_path(&top, &mut Copying::new(&mut catalog), &mut |_, _| {}).expect("import").expect("top").cid.into();
    let root = catalog.root_anchor().expect("root").expect("a root");
    catalog.set_anchor(&root, &top).expect("set");

    let (_, imported) = catalog.batch(|catalog| catalog.import_mounted(&Importer::default(), &downloads, &mut |_, _| {})).expect("import");
    assert_eq!(names_in(&catalog, &imported), ["film.mkv", "notes"], "no download under way, nor what the root's rules skip");
    assert_eq!(names_in(&catalog, &entry(&catalog, &imported, "notes")), ["a.txt", "keep.log"], "a nearer rules file says over, and is a dotfile");
}

/// The chunkers' program for tars, as built in `chunkers/`.
pub const TAR_CHUNKER: &[u8] = include_bytes!("../../chunkers/tar.wasm");

/// Make the root's top hold `chunkers/tar.wasm`, `extractors/exif.wasm`
/// and `extractors/audio.wasm`, and these rules.
pub fn root_with_chunkers(catalog: &mut Catalog, top: &Path, rules: &str) {
    std::fs::create_dir_all(top.join(crate::fs::CHUNKERS)).expect("mkdir");
    std::fs::write(top.join(crate::fs::CHUNKERS).join("tar.wasm"), TAR_CHUNKER).expect("write");
    std::fs::create_dir_all(top.join(crate::fs::EXTRACTORS)).expect("mkdir");
    std::fs::write(top.join(crate::fs::EXTRACTORS).join("exif.wasm"), crate::view::wasm::attrs_tests::EXIF).expect("write");
    std::fs::write(top.join(crate::fs::EXTRACTORS).join("audio.wasm"), crate::view::wasm::attrs_tests::AUDIO).expect("write");
    std::fs::write(top.join(".souprules"), rules).expect("write");
    let value: Link = Importer { hidden: true, ..Importer::default() }.add_path(top, &mut Copying::new(catalog), &mut |_, _| {}).expect("import").expect("top").cid.into();
    let root = catalog.root_anchor().expect("root").expect("a root");
    catalog.set_anchor(&root, &value).expect("set");
}

/// Whether a file's root links to this leaf.
pub fn has_leaf(catalog: &Catalog, file: &Link, leaf: &Link) -> bool {
    let block = catalog.get_block(file).expect("get").expect("there");
    crate::links::links(file.codec(), block.data()).expect("links").contains(leaf)
}

#[test]
fn a_watched_directory_is_cut_as_its_rules_say() {
    let scratch = Scratch::new("watch-chunker");
    let member = content(100_000, 3);
    let tarred = crate::view::tar::tests::tar(&[("member", b'0', &member, "")]);
    let watched = scratch.path().join("watched");
    std::fs::create_dir_all(watched.join("sub")).expect("mkdir");
    for (path, data) in [("a.tar", &tarred[..]), ("plain.tar", &tarred), ("sub/.souprules", b"*.tar chunker=size\n"), ("sub/b.tar", &tarred), ("c.zip", b"no chunker by that name")] {
        std::fs::write(watched.join(path), data).expect("write");
    }
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    root_with_chunkers(&mut catalog, &scratch.path().join("top"), "*.tar chunker=tar\nplain.tar chunker=size\n*.zip chunker=missing\n");

    let (_, imported) = catalog.batch(|catalog| catalog.import_mounted(&Importer::default(), &watched, &mut |_, _| {})).expect("import");
    let by_size = |data: &[u8]| -> Link { Importer::default().add_file(data, &mut crate::dag::NullSink).expect("import").cid.into() };
    let (cut, leaf) = (entry(&catalog, &imported, "a.tar"), by_size(&member));
    assert!(has_leaf(&catalog, &cut, &leaf), "the tar's member is a leaf of its own");
    assert_ne!(cut, by_size(&tarred));
    assert_eq!(entry(&catalog, &imported, "plain.tar"), by_size(&tarred), "a later rule says over");
    assert_eq!(entry(&catalog, &entry(&catalog, &imported, "sub"), "b.tar"), by_size(&tarred), "a nearer rules file says over");
    assert_eq!(entry(&catalog, &imported, "c.zip"), by_size(b"no chunker by that name"), "one that isn't there cuts by size");
    let said = catalog.attrs_of(cut.multihash()).expect("attrs");
    let program = crate::fs::chunker_named(&catalog, "tar").expect("named").expect("there");
    assert_eq!(said.get(crate::claim::Attr::CHUNKER).and_then(|heads| heads.first()).and_then(|(_, attr)| attr.value().cloned()), Some(crate::claim::Value::Link(program.cid().clone())));
    assert!(!catalog.attrs_of(by_size(&tarred).multihash()).expect("attrs").contains_key(crate::claim::Attr::CHUNKER), "what's cut by size says nothing");
}

/// A watched directory in a soup whose top's never been committed heeds
/// the rules its file will start as; once the top's committed, only the file.
#[test]
fn a_new_soup_s_watched_directories_heed_its_first_rules_till_its_top_s_committed() {
    let scratch = Scratch::new("watch-first-rules");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let skipped = |catalog: &Catalog| catalog.watch_rules().expect("rules").apply(crate::rules::Settings::default(), Path::new("film.part"), false, None).skip == Some(true);
    assert!(skipped(&catalog), "a download under way is left out before the rules file's there");
    root_with_chunkers(&mut catalog, &scratch.path().join("top"), "*.tmp skip\n");
    assert!(!skipped(&catalog), "once the top's committed, its file's what's heeded");
}

#[test]
fn a_watched_directory_s_files_are_said_of_as_its_rules_say() {
    use crate::view::wasm::attrs_tests::{photo, song};
    let scratch = Scratch::new("watch-extract");
    let watched = scratch.path().join("watched");
    std::fs::create_dir_all(watched.join("old")).expect("mkdir");
    for (path, data) in [("a.jpg", photo()), ("b.flac", song()), ("c.mp3", [song(), b"another".to_vec()].concat()), ("old/.souprules", b"* extract=none\n".to_vec()), ("old/d.jpg", photo())] {
        std::fs::write(watched.join(path), data).expect("write");
    }
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    root_with_chunkers(&mut catalog, &scratch.path().join("top"), "*.jpg extract=exif\n*.flac extract=audio,exif\n*.mp3 extract=missing\n");

    let (_, imported) = catalog.batch(|catalog| catalog.import_mounted(&Importer::default(), &watched, &mut |_, _| {})).expect("import");
    let said = |file: &Link| catalog.attrs_of(file.multihash()).expect("attrs");
    let photo = said(&entry(&catalog, &imported, "a.jpg"));
    assert_eq!(photo.get("hk.exif.make").and_then(|heads| heads.first()).and_then(|(_, attr)| attr.value().cloned()), Some(crate::claim::Value::Text("Dragonlens".to_owned())));
    let song = said(&entry(&catalog, &imported, "b.flac"));
    assert!(song.contains_key("hk.audio.title"), "{song:?}");
    assert!(!song.keys().any(|name| name.starts_with("hk.exif.")), "what an extractor doesn't read it says nothing of");
    let mp3 = entry(&catalog, &imported, "c.mp3");
    assert!(!said(&mp3).keys().any(|name| name.starts_with("hk.audio.")), "one that isn't there says nothing, and the file's imported");
    // The same photo under old/ is the same block: a.jpg's said already
    assert_eq!(entry(&catalog, &entry(&catalog, &imported, "old"), "d.jpg"), entry(&catalog, &imported, "a.jpg"));
}

#[test]
fn a_watch_stopped_stays_as_it_was_and_whats_unchanged_isnt_read_again() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("watch-stop");
    let dir = scratch.path().join("watched");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("a"), content(1000, 1)).expect("write");
    std::fs::write(dir.join("b"), content(1000, 2)).expect("write");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let importer = Importer { chunk_size: 64, ..Importer::default() };
    let (mount, first) = catalog.batch(|catalog| catalog.import_mounted(&importer, &dir, &mut |_, _| {})).expect("import");
    assert_eq!(catalog.watches().expect("watches"), std::slice::from_ref(&mount));

    // Unchanged, a file's taken for what it was, unread: it can't be read
    std::fs::set_permissions(dir.join("b"), std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let again = catalog.remount(&mount);
    std::fs::set_permissions(dir.join("b"), std::fs::Permissions::from_mode(0o644)).expect("chmod");
    assert_eq!(again.expect("remount"), first);
    // What's new is read
    std::fs::write(dir.join("c"), "new").expect("write");
    let second = catalog.remount(&mount).expect("remount");
    assert_eq!(names_in(&catalog, &second), ["a", "b", "c"]);
    // Settings changed, everything's read again, as it's another import
    let wider = Importer { chunk_size: 128, ..Importer::default() };
    let (rewatched, third) = catalog.batch(|catalog| catalog.import_mounted(&wider, &dir, &mut |_, _| {})).expect("import");
    assert_eq!(rewatched.anchor, mount.anchor, "watched again on the same anchor");
    assert_ne!(third, second);

    // Stopped, it stays as it was, and isn't imported again
    std::fs::write(dir.join("d"), "after").expect("write");
    let stopped = catalog.unwatch(Some(&rewatched.path), None).expect("unwatch").expect("was watched");
    assert_eq!(stopped.anchor, mount.anchor);
    assert!(catalog.watches().expect("watches").is_empty());
    assert!(catalog.remount(&rewatched).is_err(), "not watched");
    assert_eq!(catalog.anchor_value(&mount.anchor).expect("value"), Some(third));
    assert!(catalog.unwatch(None, Some(&mount.anchor)).expect("unwatch").is_none(), "once");
}

#[test]
fn claims_are_collected_once_theres_nothing_left_theyre_about() {
    let router = router();
    let key = |link: &crate::model::Link| owned(link.multihash()).expect("key");
    let (a, b, value) = (raw(b"tagged"), raw(b"kept"), raw(b"an anchor's value"));
    for block in [&a, &b, &value] {
        router.put_block(block, CidVersion::V1).expect("put");
    }

    // A tag stays while what it tags is here, and is judged as that goes
    let music = key(&router.tag(&link(&a), &tag("music")).expect("tag"));
    assert!(router.is_claim(music.as_ref()).expect("claim") && !router.can_collect(music.as_ref()).expect("can"));
    let (_, children) = router.collect_all(&[key(&link(&a))]).expect("collect");
    assert!(children.contains(&music), "{children:?}");
    assert!(router.can_collect(music.as_ref()).expect("can"));
    let (dropping, _) = router.collect_all(std::slice::from_ref(&music)).expect("collect");
    assert_eq!(dropping.dropped, std::slice::from_ref(&music));
    assert!(!router.is_claim(music.as_ref()).expect("claim") && tagged(&router, "music").is_empty());

    // A keep that counts references what it keeps; retracted, it goes, and
    // its tomb once it's gone
    let keep = key(&router.keep(&link(&b)).expect("keep"));
    assert!(!router.can_collect(keep.as_ref()).expect("can"));
    let tombs = router.unkeep(&link(&b)).expect("unkeep");
    let tomb = key(&tombs[0]);
    assert!(router.can_collect(keep.as_ref()).expect("can"), "retracted");
    assert!(!router.can_collect(tomb.as_ref()).expect("can"), "what it retracts is here");
    let (_, children) = router.collect_all(std::slice::from_ref(&keep)).expect("collect");
    assert!(children.contains(&tomb) && children.contains(&key(&link(&b))), "{children:?}");
    assert!(router.can_collect(tomb.as_ref()).expect("can"));
    router.collect_all(std::slice::from_ref(&tomb)).expect("collect");
    assert!(!router.is_claim(tomb.as_ref()).expect("claim"));

    // An anchor's sets are its live history while it stands, kept or
    // not, and go once it's tombed
    let anchor = router.new_anchor().expect("anchor");
    let set = key(&router.set_anchor(&anchor, &link(&value)).expect("set"));
    assert!(!router.can_collect(set.as_ref()).expect("can"));
    router.drop_anchor(&anchor).expect("drop").expect("tomb");
    assert!(router.can_collect(set.as_ref()).expect("can"), "its anchor's let go of");
}

/// What a user's devices may do in their name is given by their root key
/// alone, and counts where it's sent: a device signing as the user gives
/// nothing there.
#[test]
fn devices_are_given_the_shell_by_their_users_root_key_alone() {
    let scratch = Scratch::new("device-grants");
    let here = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let root = here.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let genesis = here.found_grants(&root).expect("found");
    let user = here.user().expect("user").expect("a user");
    let me = here.signer().expect("signer").id();
    let (laptop, phone) = (crate::keys::Key::generate().expect("key").id(), crate::keys::Key::generate().expect("key").id());
    let shell = crate::grants::serve_command("shell").expect("command");
    assert!(here.grant_devices(&root, &genesis, std::slice::from_ref(&laptop), &["/mesh/user".to_owned()], &[]).is_err(), "only what's under /serve");
    let given = here.grant_devices(&root, &genesis, std::slice::from_ref(&laptop), std::slice::from_ref(&shell), &[]).expect("grant");
    // This device, certified, signs one as the user, for the phone
    let state = here.grant_state(&genesis).expect("state").expect("a mesh");
    let forged = crate::claim::Grant::new([phone.clone()], Some(user.clone()), [shell.clone()], [], [], state.heads()).expect("grant");
    here.put_claim(&crate::claim::Claim::Grant(forged)).expect("put");
    let state = here.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.serves(&user, &laptop, &shell));
    assert!(!state.serves(&user, &phone, &shell) && !state.serves(&user, &me, &shell), "{me} signed it, not the root");

    // Elsewhere, by what's sent
    let grants: Vec<Link> = state.grants().cloned().collect();
    assert!(grants.contains(&given));
    let there = Catalog::open_repo(&scratch.path().join("there")).expect("catalog");
    for (_, data) in here.grant_blocks(&grants, &[]).expect("blocks") {
        there.put_block(&crate::claim::Claim::parse(&data).expect("a claim").block(), CidVersion::V1).expect("put");
    }
    let state = there.grant_state(&genesis).expect("state").expect("a mesh");
    assert!(state.serves(&user, &laptop, &shell) && !state.serves(&user, &phone, &shell));
    // Taken away
    here.grant_devices(&root, &genesis, std::slice::from_ref(&laptop), &[], std::slice::from_ref(&shell)).expect("grant");
    assert!(!here.grant_state(&genesis).expect("state").expect("a mesh").serves(&user, &laptop, &shell));
}

/// What trimming let go of is still looked for, as anything gone is, but
/// it's lost only once every member asked has answered and none holds it;
/// and a report's taken back once one says it does.
#[test]
fn what_s_lost_is_what_no_member_answers_it_holds() {
    use crate::health::{Elsewhere, Known};
    let scratch = Scratch::new("lost-verdicts");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let data = content(3000, 5);
    let importer = Importer { chunk_size: 1000, ..Importer::default() };
    let file: Link = importer.add_file(&data[..], &mut catalog).expect("add").cid.into();
    let leaf: Link = raw(data.get(..1000).expect("chunk")).cid().clone().into();
    catalog.keep(&file).expect("keep");
    assert!(catalog.drop_copies(leaf.multihash()).expect("drop").is_some(), "trimmed");
    assert_eq!(catalog.lost_to_ask().expect("ask"), std::slice::from_ref(&leaf), "still looked for");

    let key = leaf.multihash().to_bytes();
    let holding = |peer: &str| Elsewhere { peer: peer.to_owned(), replica: Replica { label: b"theirs".to_vec(), risks: Vec::new() }, seen: 1 };
    let asked = |peers: &[&str]| peers.iter().map(|&peer| peer.to_owned()).collect();
    let held = Known { asked: asked(&["two"]), elsewhere: [(key, vec![holding("two")])].into(), ..Known::default() };
    let none = Known { asked: asked(&["two"]), ..Known::default() };
    let silent = Known { asked: asked(&["two"]), unanswered: asked(&["three"]), ..Known::default() };
    let blocks = std::slice::from_ref(&leaf);
    assert_eq!(catalog.lost_verdicts(blocks, &held).expect("held"), (vec![], vec![]), "held isn't lost");
    assert_eq!(catalog.lost_verdicts(blocks, &silent).expect("silent"), (vec![], vec![]), "one that didn't answer may hold it");
    // Sighted once, by a member that didn't answer now: still not lost
    let stale = Known { asked: asked(&[]), unanswered: asked(&["two"]), ..held.clone() };
    assert_eq!(catalog.lost_verdicts(blocks, &stale).expect("stale"), (vec![], vec![]));
    let (lost, found) = catalog.lost_verdicts(blocks, &none).expect("none");
    assert_eq!((lost.as_slice(), found.as_slice()), (blocks, &[][..]), "no one holds it");
    catalog.settle_lost(&lost, &found).expect("report");
    assert_eq!(catalog.lost_blocks().expect("lost").len(), 1);

    // Reported, it's asked about again; a stale sighting doesn't take the
    // report back, an answer does
    assert_eq!(catalog.lost_to_ask().expect("ask"), std::slice::from_ref(&leaf), "looked for again");
    assert_eq!(catalog.lost_verdicts(blocks, &stale).expect("stale"), (vec![], vec![]));
    let (lost, found) = catalog.lost_verdicts(blocks, &held).expect("held");
    assert_eq!((lost.as_slice(), found.as_slice()), (&[][..], blocks), "a member holds it after all");
    catalog.settle_lost(&lost, &found).expect("take back");
    assert!(catalog.lost_blocks().expect("lost").is_empty(), "taken back");
    assert!(!catalog.has(leaf.multihash()).expect("has"), "and not fetched");
}

/// What's asked of every want a peer sends (`net::amino::answers`), and
/// of each trickle and tend, starts from what's few, never from a whole
/// table: a scan of every claim, multihash or claim target, each want or
/// trickle, once kept a one-core node busy.
#[test]
fn what_each_want_asks_reads_no_whole_table() {
    let router = router();
    let conn = router.db.conn();
    let dissolved = [claims::DISSOLVED_GROUP, claims::DISSOLVED_SET, claims::DISSOLVED_LOST, claims::DISSOLVED_NAME, claims::DISSOLVED_PUBLIC, claims::DISSOLVED_ATTR, claims::DISSOLVED_OTHER].map(str::to_owned);
    for sql in [claims::is_public_sql(), claims::same_as_sql(), claims::lost_since_sql(), claims::keeps_sql()].into_iter().chain(dissolved) {
        let mut explain = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).expect("prepare");
        let nulls = vec![rusqlite::types::Null; explain.parameter_count()];
        let plan: Vec<String> = explain.query_map(rusqlite::params_from_iter(nulls), |row| row.get(3)).expect("plan")
            .collect::<rusqlite::Result<_>>().expect("rows");
        // A partial index of the few, as of the keeps, is no whole table
        let whole = |step: &str| matches!(step.split(' ').take(2).collect::<Vec<_>>()[..], ["SCAN", "c" | "m" | "t"]) && !step.ends_with("INDEX claims_keep");
        // Every dissolved claim has no `claim`, so a search by that is a walk of them all
        let scans: Vec<&String> = plan.iter().filter(|step| whole(step) || step.starts_with("SEARCH t USING PRIMARY KEY (claim>") || step.ends_with("(claim=?)") && step.starts_with("SEARCH c")).collect();
        assert!(scans.is_empty(), "{scans:?} in {plan:#?}");
    }
}

/// What's asked as a member connects, of the mesh's grants, and of each
/// block a trim lets go of looks up what it's about: reading every
/// multihash, claim or shard file for it once held the node seconds.
#[test]
fn what_connecting_and_trimming_ask_reads_no_whole_table() {
    let scratch = Scratch::new("plans");
    let router = Catalog::open_repo(scratch.path()).expect("catalog");
    for sql in [claims::GRANTS, claims::USERS_OF, claims::CERTIFIED_BY, offset::HELD_ELSEWHERE] {
        let mut explain = router.db.conn().prepare(&format!("EXPLAIN QUERY PLAN {sql}")).expect("prepare");
        let nulls = vec![rusqlite::types::Null; explain.parameter_count()];
        let plan: Vec<String> = explain.query_map(rusqlite::params_from_iter(nulls), |row| row.get(3)).expect("plan")
            .collect::<rusqlite::Result<_>>().expect("rows");
        let few = |step: &str| ["claims_grant", "claims_device"].iter().any(|index| step.ends_with(index));
        // A shard directory's files are all of them, found by it alone
        let scans: Vec<&String> = plan.iter()
            .filter(|step| ["SCAN c", "SCAN d", "SCAN m", "SCAN t", "SCAN u", "SCAN s"].iter().any(|scan| *step == scan || step.starts_with(&format!("{scan} "))) && !few(step)
                || step.contains("shard_files") && step.ends_with("(dir=?)"))
            .collect();
        assert!(scans.is_empty(), "{scans:?} in {plan:#?}");
    }
}

/// What each look at the standing jobs asks, and `hk job ls`: which
/// devices a job's pinned on, which serves there are, and what devices are
/// called. Each once read every multihash or claim target, in order or in
/// search of a few, 115 MB a second of reads on ender and miny alike.
#[test]
fn what_a_look_at_the_standing_jobs_asks_reads_no_whole_table() {
    let scratch = Scratch::new("plans");
    let router = Catalog::open_repo(scratch.path()).expect("catalog");
    for sql in [super::pinned_sql(), claims::SERVED.to_owned(), claims::names_sql()] {
        let mut explain = router.db.conn().prepare(&format!("EXPLAIN QUERY PLAN {sql}")).expect("prepare");
        let nulls = vec![rusqlite::types::Null; explain.parameter_count()];
        let plan: Vec<String> = explain.query_map(rusqlite::params_from_iter(nulls), |row| row.get(3)).expect("plan")
            .collect::<rusqlite::Result<_>>().expect("rows");
        let few = |step: &str| step.ends_with("claims_serve");
        let scans: Vec<&String> = plan.iter()
            .filter(|step| ["SCAN c", "SCAN d", "SCAN m", "SCAN t"].iter().any(|scan| *step == scan || step.starts_with(&format!("{scan} "))) && !few(step))
            .collect();
        assert!(scans.is_empty(), "{scans:?} in {plan:#?}");
    }
}

/// A dissolved claim retracted and collected leaves its tomb, which goes
/// with the block it was about, though nothing here but the tomb says so:
/// and so for a tomb put before there was a table of that.
#[test]
fn a_tomb_follows_what_its_gone_claim_was_about() {
    let scratch = Scratch::new("tombs-about");
    let mut catalog = Catalog::open_repo(scratch.path()).expect("catalog");
    let (tagged, other) = (raw(b"tagged"), raw(b"never tagged"));
    for leaf in [&tagged, &other] {
        catalog.put_block(leaf, CidVersion::V1).expect("put");
    }
    let tag = crate::claim::tag("gone").expect("tag");
    let target = link(&tagged);
    let claim = catalog.tag(&target, &tag).expect("tag");
    catalog.untag(&target, &tag).expect("untag");
    catalog.claims().expect("claims").remove(claim.multihash()).expect("remove");
    let tombs = |catalog: &Catalog, leaf: &Block| -> usize {
        catalog.claims_on(&[owned(leaf.cid().multihash()).expect("key")]).expect("claims").iter()
            .filter(|(_, data)| matches!(crate::claim::Claim::parse(data), Some(crate::claim::Claim::Tomb(_))))
            .count()
    };
    assert_eq!((tombs(&catalog, &tagged), tombs(&catalog, &other)), (1, 0));
    catalog.db.conn().execute_batch("DELETE FROM tombs_about").expect("as an older build left it");
    assert_eq!(tombs(&catalog, &tagged), 0);
    drop(catalog);
    catalog = Catalog::open_repo(scratch.path()).expect("catalog");
    assert_eq!((tombs(&catalog, &tagged), tombs(&catalog, &other)), (1, 0), "noted as it's opened");

    // And one about a claim that's itself about the block
    let standing = catalog.tag(&link(&other), &tag).expect("tag");
    let about_it = catalog.tag(&standing, &tag).expect("tag");
    catalog.untag(&standing, &tag).expect("untag");
    catalog.claims().expect("claims").remove(about_it.multihash()).expect("remove");
    assert_eq!(tombs(&catalog, &other), 1, "found as the claim it was about is");
}

/// A repo moved elsewhere has its work directories, and what's committed
/// from them read where it is, in it still: they're recorded from it. One
/// an older build recorded whole, and moved since, is found too.
#[test]
fn a_moved_repo_finds_its_work_directories() {
    let scratch = Scratch::new("moved-repo");
    let (first, second, third) = (scratch.path().join("first"), scratch.path().join("second"), scratch.path().join("third"));
    let mut catalog = Catalog::open_repo(&first).expect("catalog");
    let anchor = catalog.new_anchor().expect("anchor");
    let path = first.join("work").join(anchor.to_string());
    std::fs::create_dir_all(&path).expect("work");
    std::fs::write(path.join("page"), "written").expect("write");
    let mount = Mount { anchor: anchor.clone(), path, chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
    catalog.mount(&mount).expect("mount");
    catalog.import_overlay(&mount).expect("commit");
    let check = |catalog: &Catalog, dir: &Path| {
        assert_eq!(catalog.mounts().expect("mounts").first().expect("one").path, dir.join("work").join(anchor.to_string()));
        let files = catalog.external_files(None).expect("files");
        assert_eq!(files.len(), 1);
        assert!(files.iter().all(|file| file.path.starts_with(dir.join("work")) && !file.changed()), "{files:?}");
        let value = catalog.anchor_value(&anchor).expect("value").expect("set");
        let page = crate::export::list(catalog, &value).expect("list").into_iter().next().expect("page");
        assert_eq!(crate::export::read_at(catalog, &page.cid, 0, 100).expect("read"), b"written");
    };
    check(&catalog, &first);
    drop(catalog);
    std::fs::rename(&first, &second).expect("move");
    let catalog = Catalog::open_repo(&second).expect("catalog");
    check(&catalog, &second);

    let whole = |table: &str| format!("UPDATE {table} SET path = CAST('{}/' || CAST(path AS TEXT) AS BLOB)", second.display());
    catalog.db.conn().execute_batch(&format!("{}; {}; DELETE FROM migrations WHERE name = '{PATHS_INSIDE}'", whole("mounts"), whole("external_files"))).expect("as an older build");
    drop(catalog);
    std::fs::rename(&second, &third).expect("move");
    check(&Catalog::open_repo(&third).expect("catalog"), &third);
}

/// A connection keeps every statement hk prepares, not rusqlite's 16: a
/// daemon goes round dozens in turn, and past 16 each pushed out one it
/// would want again, to be made afresh.
#[test]
fn a_connection_keeps_its_statements_prepared() {
    let db = Db::memory().expect("db");
    let many = 200;
    for n in 0..many {
        db.conn().prepare_cached(&format!("SELECT {n}")).expect("prepare").query_row([], |_| Ok(())).expect("run");
    }
    // What SQLite still holds of this connection's statements: only those
    // the cache kept, the rest having been finalized as they were let go
    let mut held = 0;
    // SAFETY: the handle is the open connection's own, only read here, and
    // nothing prepares or finalizes on it meanwhile
    unsafe {
        let handle = db.conn().handle();
        let mut stmt = rusqlite::ffi::sqlite3_next_stmt(handle, std::ptr::null_mut());
        while !stmt.is_null() {
            held += 1;
            stmt = rusqlite::ffi::sqlite3_next_stmt(handle, stmt);
        }
    }
    assert!(held >= many, "kept {held} of {many} statements");
}

/// Anchors are listed by where they're mounted now, or were; and what
/// nothing keeps by its tops, with the names those have had.
#[test]
fn anchors_and_trash_are_listed_by_the_names_theyve_had() {
    use super::names::Standing;
    let scratch = Scratch::new("listed");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let [kept, dropped, inside, never] = [(); 4].map(|()| repo.new_anchor().expect("anchor"));
    let file = public_tree(&mut repo, &scratch, "file", &[("a", "a file")], &[]);
    let holds = public_tree(&mut repo, &scratch, "holds", &[], &[("inside", &inside)]);
    for anchor in [&kept, &inside, &never] {
        repo.set_anchor(anchor, &file).expect("set");
    }
    repo.set_anchor(&dropped, &holds).expect("set");
    let root = repo.root_anchor().expect("root").expect("a root");
    let before = public_tree(&mut repo, &scratch, "before", &[], &[("kept", &kept), ("dropped", &dropped)]);
    repo.set_anchor(&root, &before).expect("set");
    let after = public_tree(&mut repo, &scratch, "after", &[], &[("kept", &kept)]);
    repo.set_anchor(&root, &after).expect("set");

    let anchors = repo.anchors_named().expect("named");
    let names = |anchor: &Link| anchors.iter().find(|(found, ..)| found == anchor).expect("listed").2.clone();
    assert_eq!(anchors.len(), 4, "all but the root");
    assert_eq!(names(&kept), [("kept".into(), Standing::Now)].into());
    assert_eq!(names(&dropped), [("dropped".into(), Standing::Gone)].into());
    assert_eq!(names(&inside), [("dropped/inside".into(), Standing::Gone)].into(), "gone with what it's in");
    assert_eq!(names(&never), [].into());
    // Its name taken by another, it's not what's there
    let taken = public_tree(&mut repo, &scratch, "taken", &[], &[("kept", &never)]);
    repo.set_anchor(&root, &taken).expect("set");
    let anchors = repo.anchors_named().expect("named");
    let names = |anchor: &Link| anchors.iter().find(|(found, ..)| found == anchor).expect("listed").2.clone();
    assert_eq!((names(&kept), names(&never)), ([("kept".into(), Standing::Older)].into(), [("kept".into(), Standing::Now)].into()));
    // What `hk lost ls` lists unasked: what's there now, or may be
    let listed = [&kept, &never, &dropped].map(|cid| super::names::may_be_now(&names(cid)));
    assert_eq!(listed, [false, true, false]);
    assert!(super::names::may_be_now(&std::collections::BTreeMap::new()), "none found, so nothing says it's past");
    assert!(super::names::may_be_now(&[("cid/x/y".into(), super::names::Standing::Loose)].into()), "in no anchor, so nothing says it's past");
    repo.set_anchor(&root, &after).expect("set");

    // What's held is no trash, however old; what's added and never kept is,
    // by its top
    let old: Vec<Link> = repo.trash().expect("trash").tops.into_iter().map(|(cid, _)| cid).collect();
    let loose = public_tree(&mut repo, &scratch, "loose", &[("b", "loose file"), ("c", "another")], &[]);
    let trash = repo.trash().expect("trash");
    assert!(![&before, &after, &file, &holds].into_iter().any(|cid| trash.tops.iter().any(|(top, _)| top == cid)));
    let new: Vec<Link> = trash.tops.into_iter().map(|(cid, _)| cid).filter(|cid| !old.contains(cid)).collect();
    assert_eq!(new, [loose], "its files go with it");
    assert!(trash.blocks >= 3 && trash.bytes > 0);

    // Let go of, an anchor's value is, by the name it had
    let gone = public_tree(&mut repo, &scratch, "gone", &[("d", "goes")], &[]);
    repo.set_anchor(&never, &gone).expect("set");
    repo.drop_anchor(&never).expect("drop");
    let trash = repo.trash().expect("trash");
    let (_, names) = trash.tops.iter().find(|(cid, _)| *cid == gone).expect("trash");
    assert_eq!(names, &[("kept".into(), Standing::Older)].into());
    assert!(repo.anchors_named().expect("named").iter().all(|(anchor, ..)| *anchor != never));
}

/// A listing's short name for a CID, the end of it, finds it again: one
/// put here, one only linked to or claimed about, and an anchor. Claims
/// held in their own CIDs, and views, end as other things do, so they've
/// none, and don't make another's stand for two.
#[test]
fn a_short_name_finds_the_cid_it_ends() {
    use super::short::{LEN, Short};
    let short = |cid: &Link| Short(cid).to_string();
    let end = |text: &str, len: usize| text.get(text.len().saturating_sub(len)..).expect("ASCII").to_owned();
    let scratch = tempfile::tempdir().expect("scratch");
    let repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");

    let importer = crate::import::Importer { chunk_size: 100, ..crate::import::Importer::default() };
    let data: Vec<u8> = (0..500u32).flat_map(u32::to_le_bytes).collect();
    let mut elsewhere = Catalog::open_repo(&scratch.path().join("elsewhere")).expect("catalog");
    let root: Link = importer.add_file(&data[..], &mut elsewhere).expect("add").cid.into();
    let top = elsewhere.get_block(&root).expect("get").expect("there");
    let chunk = crate::links::links(top.cid().codec(), top.data()).expect("links").remove(0);
    let claimed = link(&raw(b"claimed about, and not here"));
    repo.put_block(&top, CidVersion::V1).expect("put");
    repo.keep(&claimed).expect("keep");
    let anchor = repo.new_anchor().expect("anchor");
    let set = repo.set_anchor(&anchor, &root).expect("set");
    for cid in [&root, &chunk, &claimed, &anchor] {
        let name = short(cid);
        assert_eq!((name.len(), cid.to_string().ends_with(&name)), (LEN, true));
        assert_eq!(repo.by_short(&name).expect("find"), std::slice::from_ref(cid), "{cid}");
        // Any more of it does as well, and a little less
        assert_eq!(repo.by_short(&end(&cid.to_string(), 20)).expect("find"), std::slice::from_ref(cid));
        assert_eq!(repo.by_short(&end(&name, 8)).expect("find"), std::slice::from_ref(cid));
    }

    // A tag on a block ends in its CID: in its bytes, and for one length of
    // claim in five, as it's written too
    let tags: Vec<Link> = (1..=5).map(|len| repo.tag(&claimed, &tag(&"x".repeat(len))).expect("tag")).collect();
    let tagged = tags.iter().find(|cid| cid.to_string().ends_with(&short(&claimed))).expect("one ends the same").clone();
    let view = crate::claim::view(&anchor, &crate::keys::Key::generate().expect("key").id()).expect("view");
    let v0: Link = "QmdfTbBqBPQ7VNxZEYEj14VmRuZBkqFbiwReogJgS1zR1n".parse().expect("v0");
    for cid in [&set, &tagged, &view, &tag("a tag as long as any"), &v0] {
        assert_eq!(short(cid), cid.to_string(), "in full");
    }
    assert_eq!(repo.by_short(&short(&claimed)).expect("find"), std::slice::from_ref(&claimed));

    // By the index of their ends, not by reading every hash
    let sql = format!("EXPLAIN QUERY PLAN SELECT multihash FROM multihashes WHERE substr(multihash, -{}) = x'00'", super::short::INDEXED);
    let plan: String = repo.db.conn().query_row(&sql, [], |row| row.get(3)).expect("plan");
    assert!(plan.contains("INDEX multihashes_end"), "{plan}");

    for none in ["", "homework", "nothing/here", &end(&short(&root), 7), &short(&link(&raw(b"never heard of")))] {
        assert_eq!(repo.by_short(none).expect("find"), Vec::<Link>::new(), "{none}");
    }
    // Two that end alike are both given
    let mut twin = claimed.multihash().to_bytes();
    twin[2] ^= 1;
    let twin = Link::decode(&[&[1, 0x55][..], &twin].concat()).expect("cid");
    repo.keep(&twin).expect("keep");
    assert_eq!(repo.by_short(&short(&claimed)).expect("find").len(), 2);
}

/// A tag or a note another device gave a file, heard only once the file
/// had been saved over here, is carried to what's there now, as setting
/// the anchor would have done had it been heard in time; and the old
/// version gives the tag up. A scenario's tag missed so, one run in eight.
#[test]
fn whats_said_late_of_a_file_saved_over_is_carried_to_it() {
    let scratch = Scratch::new("carry-late");
    let mut repo = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let user = crate::keys::Key::generate().expect("key");
    repo.set_user(&user.id()).expect("user");
    let device = repo.signer().expect("signer").id();
    repo.certify(&user, &device).expect("certify");
    let other = crate::keys::Key::generate().expect("key");
    repo.certify(&user, &other.id()).expect("certify");
    let notes = repo.new_anchor().expect("anchor");
    let first = public_tree(&mut repo, &scratch, "first", &[("page.md", "first")], &[]);
    repo.set_anchor(&notes, &first).expect("set");
    let root = repo.root_anchor().expect("root").expect("a root");
    let top = public_tree(&mut repo, &scratch, "top", &[], &[("notes", &notes)]);
    repo.set_anchor(&root, &top).expect("set");
    let at = |repo: &Catalog| crate::fs::find(repo, Path::new("notes/page.md")).expect("find").at.expect("there");
    let was = at(&repo);
    // Saved over here before what the other device said arrives
    let second = public_tree(&mut repo, &scratch, "second", &[("page.md", "second")], &[]);
    repo.set_anchor(&notes, &second).expect("set");
    let now = at(&repo);
    assert_ne!(was, now);
    // What's worked out, of every file, sets nothing going
    let typed = Claim::Group(crate::claim::Group::new([was.clone()], crate::claim::tag("mime:text/plain").expect("tag")).expect("group"));
    let worked = Claim::Attr(crate::claim::Attr::new([was.clone()], "hk.made", Some(crate::claim::Value::Text("by a job".into()))).expect("attr"));
    for claim in [&typed, &worked] {
        repo.put_block(&claim.block(), CidVersion::V1).expect("put");
        sign(&repo, &other, &claim.cid());
    }
    let first_look = repo.carry_late(0, 1000).expect("carry");
    assert_eq!(first_look.carried, 0);
    let said = crate::claim::tag("said").expect("tag");
    let tag = Claim::Group(crate::claim::Group::new([was.clone()], said.clone()).expect("group"));
    let note = Claim::Attr(crate::claim::Attr::new([was.clone()], "xdg.comment", Some(crate::claim::Value::Text("said there".into()))).expect("attr"));
    for claim in [&tag, &note] {
        repo.put_block(&claim.block(), CidVersion::V1).expect("put");
        sign(&repo, &other, &claim.cid());
    }
    let claims = repo.claims().expect("claims");
    assert_eq!(claims.tags(now.multihash()).expect("tags"), Vec::<Link>::new(), "not yet");

    let late = repo.carry_late(first_look.last, 1000).expect("carry");
    assert_eq!(late.carried, 1);
    assert_eq!(claims.tags(now.multihash()).expect("tags"), [said], "the tag's of what's there now");
    assert_eq!(claims.tags(was.multihash()).expect("tags"), Vec::<Link>::new(), "and no longer of what was");
    let notes_now = repo.attrs_of(now.multihash()).expect("attrs");
    assert_eq!(notes_now.get("xdg.comment").and_then(|heads| heads.first()).and_then(|(_, attr)| attr.value().cloned()), Some(crate::claim::Value::Text("said there".into())));
    assert!(!notes_now.contains_key("hk.made"), "nor what was worked out of what was");
    // Looked at once: from there on, nothing more
    let again = repo.carry_late(late.last, 1000).expect("carry");
    assert_eq!((again.looked, again.carried), (0, 0));
}
