//! Room for leaves: placement by what space costs on each volume.

use super::*;
use crate::config::Capacity;

/// Attach an in-memory database volume of raw blocks, on no disk, so a
/// filesystem of its own.
fn extra(router: &mut Catalog, name: &str) {
    let db = Db::memory().expect("db");
    let volume = Volume::sqlite(name, db.clone(), vec![Box::new(RawStore::open(db).expect("raw"))]).expect("volume");
    router.add(name, volume).expect("add");
}

fn capacities(own: Option<u64>, volumes: &[(&str, u64)]) -> Capacities {
    Capacities { own: own.map(Capacity::Bytes), volumes: volumes.iter().map(|&(name, capacity)| (name.to_owned(), Capacity::Bytes(capacity))).collect() }
}

/// The volumes a block is on, by name.
fn on(router: &Catalog, block: &Block) -> Vec<String> {
    router.placements(block.cid().multihash()).expect("placements").into_iter().filter_map(|(v, _)| Some(router.volumes.get(v)?.name.clone())).collect()
}

fn put(router: &Catalog, block: &Block) {
    router.put_block(block, CidVersion::V1).expect("put");
}

fn label(router: &Catalog, name: &str) -> Vec<u8> {
    router.volumes.iter().find(|volume| volume.name == name).map(|volume| volume.label().to_vec()).expect("volume")
}

#[test]
fn leaves_go_where_space_costs_least_and_structure_stays() {
    let mut router = router();
    extra(&mut router, "usb");
    let loading = router.load_volumes(&capacities(Some(1000), &[("usb", 1000)]));
    assert_eq!(loading, Loading { own: true, unstated: Vec::new(), missing: Vec::new(), loaded: 2 });
    assert_eq!(router.filesystems().expect("filesystems").len(), 2, "on no disk, each its own");
    let leaves: Vec<Block> = [100, 100, 50, 50].iter().enumerate().map(|(i, &len)| raw(&vec![u8::try_from(i).unwrap_or_default(); len])).collect();
    for leaf in &leaves {
        put(&router, leaf);
    }
    let placed: Vec<Vec<String>> = leaves.iter().map(|leaf| on(&router, leaf)).collect();
    assert_eq!(placed, [["db"], ["usb"], ["db"], ["usb"]], "each where it's cheaper with it, the first of equals");
    let stored: Vec<u64> = router.filesystems().expect("filesystems").iter().map(Filesystem::stored).collect();
    assert_eq!(stored, [150, 150]);
    // The database is cheaper now, but structure would stay there anyway
    put(&router, &raw(&[9; 10]));
    let data = crate::dagcbor::to_vec(&crate::model::Ipld::List(vec![crate::model::Ipld::Link(leaves[1].cid().clone().into())])).expect("encode");
    let structure = Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into());
    put(&router, &structure);
    assert_eq!(on(&router, &structure), ["db"]);
    // What's offered is the cheapest
    let offer = router.offer().expect("offer");
    assert_eq!(offer.fill, Some(crate::balance::Fill { stored: 150, capacity: 1000 }));
    assert_eq!(router.room().expect("room"), Some(850));
}

#[test]
fn a_volume_with_no_capacity_takes_no_copies() {
    let mut router = router();
    extra(&mut router, "usb");
    extra(&mut router, "spare");
    // Nothing stated, blocks go where they always have
    let before = raw(b"before");
    put(&router, &before);
    assert_eq!(on(&router, &before), ["db"]);
    assert_eq!(router.copy_cost(&[label(&router, "db")]).expect("cost"), None, "how full isn't known");
    let loading = router.load_volumes(&capacities(None, &[("usb", 1000), ("gone", 5)]));
    assert_eq!(loading, Loading { own: false, unstated: vec!["spare".to_owned()], missing: vec!["gone".to_owned()], loaded: 1 });
    for i in 0..4u8 {
        let leaf = raw(&[i; 10]);
        put(&router, &leaf);
        assert_eq!(on(&router, &leaf), ["usb"]);
    }
    // The repo's own volumes take none, so a copy there costs all there
    // is, and moves to one that takes it
    assert_eq!(router.copy_cost(&[label(&router, "db")]).expect("cost"), Some(f64::INFINITY));
    assert!(router.copy_cost(&[label(&router, "usb")]).expect("cost").is_some_and(f64::is_finite));
    let key = before.cid().multihash();
    assert_eq!(router.cheaper_for(key, 6, 1.0).expect("cheaper"), Some(0));
    assert_eq!(router.cheaper_for(key, 6, 0.0).expect("cheaper"), None, "worth nothing, it's worth no space");
    assert!(router.move_to(key, 0).expect("move"));
    assert_eq!(on(&router, &before), ["usb"]);
    assert_eq!(router.get_block(&before.cid().clone().into()).expect("get"), Some(before.clone()));
    assert!(router.own_labels().expect("labels").contains(&label(&router, "usb")), "what's on it this node may let go of");
    assert!(!router.own_labels().expect("labels").contains(&label(&router, "spare")));
}

#[test]
fn copies_dont_move_beside_a_copy_on_the_same_disk() {
    let mut router = router();
    extra(&mut router, "usb");
    extra(&mut router, "stay");
    router.load_volumes(&capacities(Some(1000), &[("usb", 1000)]));
    let leaf = raw(b"leaf");
    put(&router, &leaf);
    let key = leaf.cid().multihash();
    let (Some(id), Some(stay)) = (router.db.lookup(key).expect("lookup"), router.volumes.iter().position(|volume| volume.name == "stay")) else {
        panic!("no leaf, or no stay");
    };
    assert!(router.copy_into(stay, id, &leaf).expect("copy"));
    assert_eq!(on(&router, &leaf), ["db", "stay"]);
    router.add_risk("usb", "disk:one").expect("risk");
    router.add_risk("stay", "disk:one").expect("risk");
    assert_eq!(router.cheaper_for(key, 4, 1.0).expect("cheaper"), None, "usb is on the disk stay is on");
    router.remove_risk("stay", "disk:one").expect("unrisk");
    assert_eq!(router.cheaper_for(key, 4, 1.0).expect("cheaper"), Some(1));
}

#[test]
fn volumes_on_one_filesystem_share_a_fill_as_the_config_says() {
    let scratch = Scratch::new("room-shared");
    let repo = scratch.path().join("repo");
    Catalog::open_repo(&repo).expect("open").add_volume("usb", &scratch.path().join("usb")).expect("add");
    std::fs::write(repo.join(crate::config::FILE), "[volume.default]\ncapacity = 1000\n\n[volume.usb]\ncapacity = 500\n").expect("config");
    let router = Catalog::open_repo(&repo).expect("reopen");
    let filesystems = router.filesystems().expect("filesystems");
    let shared: Vec<(Vec<String>, u64)> = filesystems.iter().map(|filesystem| (filesystem.names.clone(), filesystem.capacity())).collect();
    assert_eq!(shared, [(vec!["db".to_owned(), "shards".to_owned(), "usb".to_owned()], 1500)]);
    assert!(router.room().expect("room").is_some_and(|room| room <= 1500));
    drop(router);

    // What a node's `capacity` once said is read as the default volume's
    std::fs::write(repo.join(crate::config::FILE), "[node]\ncapacity = 700\n").expect("config");
    let router = Catalog::open_repo(&repo).expect("reopen");
    let capacities: Vec<u64> = router.filesystems().expect("filesystems").iter().map(Filesystem::capacity).collect();
    assert_eq!(capacities, [700]);
}

#[test]
fn a_new_repo_keeps_half_the_room_on_its_filesystem_as_its_config_says() {
    let scratch = Scratch::new("room-share");
    let repo = scratch.path().join("repo");
    let router = Catalog::open_repo(&repo).expect("open");
    let written = std::fs::read_to_string(repo.join(crate::config::FILE)).expect("config written");
    assert_eq!(written, crate::config::DEFAULT_FILE);
    // Half of what's kept and free, which moves only as the rest of the
    // disk does. Other tests write to the disk meanwhile, so it's measured
    // between two looks at what's free, and is half of something between
    let measured = |what: &str| {
        let before = free_space(&repo).expect("free");
        router.measure().expect("measure");
        let after = free_space(&repo).expect("free");
        let [filesystem] = router.filesystems().expect("filesystems") else {
            panic!("one filesystem, the repo's");
        };
        assert_eq!(filesystem.names, ["db", "shards"]);
        let half = |free: u64| Capacity::Share(0.5).of(free.saturating_add(filesystem.stored()));
        let (low, high) = (half(before.min(after)), half(before.max(after)));
        let slack = 1 << 16;
        assert!((low.saturating_sub(slack)..=high.saturating_add(slack)).contains(&filesystem.capacity()), "{what}: {} against {low}..={high}", filesystem.capacity());
    };
    measured("new");
    let leaf = Block::hash(Cidv1Spec::default(), vec![7; 4096].into());
    put(&router, &leaf);
    measured("a leaf kept takes from free what it adds to kept");
}

#[test]
fn the_publics_share_is_of_every_capacity_together() {
    let mut router = router();
    assert_eq!(router.public_fill(0.1).expect("fill"), None);
    extra(&mut router, "usb");
    router.load_volumes(&capacities(Some(1000), &[("usb", 1000)]));
    assert_eq!(router.public_fill(0.1).expect("fill"), Some(crate::balance::Fill { stored: 0, capacity: 200 }));
}

#[test]
fn a_second_copy_goes_on_another_disk_and_can_go_again() {
    let scratch = Scratch::new("room-second");
    let mut router = router();
    // Two directories on the scratch directory's disk, and a database in
    // memory, on none
    router.add_volume("a", &scratch.path().join("a")).expect("add");
    router.add_volume("b", &scratch.path().join("b")).expect("add");
    router.load_volumes(&capacities(Some(1000), &[("a", 1000), ("b", 1000)]));
    let leaf = raw(b"precious");
    put(&router, &leaf);
    let key = leaf.cid().multihash();
    let first = on(&router, &leaf);
    assert_eq!(first.len(), 1);
    let f = router.second_for(key, 8, 1.0).expect("second").expect("somewhere");
    assert!(router.copy_onto(key, f).expect("copy"));
    let both = on(&router, &leaf);
    assert_eq!(both.len(), 2, "{both:?}");
    // Not a third: what's left shares a disk with a copy, a and b
    assert_eq!(router.second_for(key, 8, 1.0).expect("second"), None);
    // The second goes again, and none's worth its space at nothing
    let second = both.iter().find(|name| !first.contains(name)).expect("second");
    assert!(router.drop_on(key, &label(&router, second)).expect("drop"));
    assert_eq!(on(&router, &leaf), first);
    assert_eq!(router.second_for(key, 8, 0.0).expect("second"), None);
    // And never the last copy
    assert!(!router.drop_on(key, &label(&router, &first[0])).expect("drop"));
}

/// A node's catalog hands a copy onto another disk here to the thread
/// that makes them, not making it itself: made as audits decided them,
/// through rclone, they held miny's loop for seconds.
#[test]
fn a_second_copy_is_made_by_the_thread_it_is_handed_to() {
    let scratch = crate::testutil::Scratch::new("room-copying-here");
    // The other disk a filesystem apart, as it's for: memory's
    let apart = tempfile::Builder::new().prefix("hk-test-usb-").tempdir_in("/dev/shm").expect("apart");
    let (repo, usb) = (scratch.path().join("repo"), apart.path().join("usb"));
    let roomy = capacities(Some(1 << 30), &[("usb", 1 << 30)]);
    let mut catalog = Catalog::open_repo(&repo).expect("open");
    catalog.add_volume("usb", &usb).expect("add");
    catalog.load_volumes(&roomy);
    let leaf = raw(b"a leaf for another disk");
    put(&catalog, &leaf);
    let key = leaf.cid().multihash();
    let f = catalog.second_for(key, 100, 1.0).expect("second").expect("somewhere");
    // Handed, not made
    let (held, handed) = super::super::copying_here::held();
    catalog.set_copying_here(held);
    assert!(catalog.second_copy(key, f).expect("handed"));
    assert_eq!(on(&catalog, &leaf), ["db"], "not copied by the catalog itself");
    assert_eq!(handed.try_recv().ok(), Some((key.to_bytes(), label_of(&catalog, "usb"))));
    // And the thread makes it
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    catalog.set_copying_here(super::super::copying_here::run(repo.clone(), roomy, std::sync::Arc::clone(&stop)));
    assert!(catalog.second_copy(key, f).expect("handed"));
    // Made by the thread, in time, and recorded where any catalog sees it
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut seen = Vec::new();
    while std::time::Instant::now() < deadline {
        let fresh = Catalog::open_repo_as_is(&repo).expect("open");
        seen = on(&fresh, &leaf);
        if seen.iter().any(|name| name == "usb") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(seen.iter().any(|name| name == "usb"), "copied onto usb by the thread: {seen:?}");
    // Handed again once it's there, it's left be
    let mut again = Catalog::open_repo_as_is(&repo).expect("open");
    again.load_volumes(&capacities(Some(1 << 30), &[("usb", 1 << 30)]));
    assert!(!again.copy_by_label(&key.to_bytes(), label_of(&again, "usb")).expect("copy"), "already there");
}

fn label_of(catalog: &Catalog, name: &str) -> super::volume::Label {
    catalog.volumes.iter().find(|volume| volume.name == name).map(super::volume::Volume::label).expect("volume")
}

#[test]
fn structure_copied_to_another_disk_takes_its_claims_and_a_catalog_can_be_rebuilt_from_it() {
    let scratch = Scratch::new("room-structure");
    let usb = scratch.path().join("usb");
    let mut catalog = router();
    catalog.add_volume("usb", &usb).expect("add");
    catalog.load_volumes(&capacities(Some(1000), &[("usb", 1000)]));
    let leaf = raw(b"a leaf");
    put(&catalog, &leaf);
    let data = crate::dagcbor::to_vec(&crate::model::Ipld::List(vec![crate::model::Ipld::Link(leaf.cid().clone().into())])).expect("encode");
    let structure = Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into());
    put(&catalog, &structure);
    let key = structure.cid().multihash();
    assert_eq!(on(&catalog, &structure), ["db"]);
    // A keep of it alone dissolves into its CID; one of it and more is hashed
    let keep = |targets: Vec<Link>| Claim::Keep(crate::claim::Keep::new(targets).expect("keep")).block();
    let dissolved = keep(vec![structure.cid().clone().into()]);
    let hashed = keep(vec![structure.cid().clone().into(), raw(b"elsewhere").cid().clone().into()]);
    put(&catalog, &dissolved);
    put(&catalog, &hashed);
    assert_eq!(dissolved.cid().hashcode(), IDENTITY);

    // Copied to the other disk, the claims about it go along
    let f = catalog.second_for(key, 100, 1.0).expect("second").expect("somewhere");
    assert!(catalog.copy_onto(key, f).expect("copy"));
    assert_eq!(on(&catalog, &structure), ["db", "usb"]);
    assert_eq!(on(&catalog, &hashed), ["db", "usb"]);
    // The catalog's own copy, the index, never goes; the other may
    assert!(!catalog.drop_on(key, &label(&catalog, "db")).expect("drop"));

    // A catalog that has only that disk knows the structure and its keeps
    let mut rebuilt = router();
    rebuilt.add_volume("usb", &usb).expect("add");
    assert!(rebuilt.has(key).expect("has"));
    let claims = rebuilt.claims().expect("claims");
    assert!(claims.has(hashed.cid().multihash()).expect("has"));
    let kept = claims.keeps().expect("keeps");
    assert!(kept.iter().any(|cid| cid.multihash() == key), "{kept:?}");
    assert!(Claim::parse(dissolved.data()).is_some_and(|claim| claims.has_dissolved(&claim).expect("has")));
        assert_eq!(rebuilt.placements(dissolved.cid().multihash()).expect("placements"), [], "a dissolved claim is never a placement");

    assert!(catalog.drop_on(key, &label(&catalog, "usb")).expect("drop"));
    assert_eq!(on(&catalog, &structure), ["db"]);
}

#[test]
fn a_volume_another_member_holds_copies_on_is_no_longer_this_nodes_to_let_go_on() {
    let mut router = router();
    extra(&mut router, "shared");
    router.load_volumes(&capacities(Some(1000), &[("shared", 1000)]));
    let leaf = raw(b"on a volume two mount");
    put(&router, &leaf);
    let shared = label(&router, "shared");
    let v = router.volumes.iter().position(|volume| volume.name == "shared").expect("shared");
    let id = router.db.lookup(leaf.cid().multihash()).expect("id").expect("known");
    if !on(&router, &leaf).contains(&"shared".to_owned()) {
        assert!(router.copy_into(v, id, &leaf).expect("copy"));
    }
    if !on(&router, &leaf).contains(&"db".to_owned()) {
        assert!(router.copy_into(0, id, &leaf).expect("copy"));
    }
    assert!(router.own_labels().expect("labels").contains(&shared));
    // Another member's been seen with a copy on it: it mounts it too
    router.db.conn().execute_batch(
        "CREATE TABLE sightings (block INTEGER, label BLOB, peer TEXT, risks TEXT, seen INTEGER, PRIMARY KEY (block, label)) WITHOUT ROWID",
    ).expect("sightings");
    router.db.conn().execute("INSERT INTO sightings VALUES (1, ?1, 'them', '', 0)", [shared.as_slice()]).expect("sight");
    assert!(!router.own_labels().expect("labels").contains(&shared));
    // So letting go here leaves the copy there
    router.drop_copies(leaf.cid().multihash()).expect("drop");
    assert_eq!(on(&router, &leaf), ["shared"]);
}

/// Each volume's bytes as counted as blocks come and go.
fn counted(router: &Catalog) -> Vec<(i64, i64)> {
    let mut stmt = router.db.conn().prepare("SELECT volume, bytes FROM stored WHERE bytes != 0 ORDER BY volume").expect("prepare");
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).expect("query").collect::<rusqlite::Result<_>>().expect("rows")
}

/// Each volume's bytes, found by looking at every block.
fn scanned(router: &Catalog) -> Vec<(i64, i64)> {
    let mut stmt = router.db.conn()
        .prepare("SELECT volume, sum(size) AS bytes FROM (SELECT b.volume, (SELECT max(size) FROM holdings h WHERE h.block = b.block) AS size FROM blocks b) GROUP BY volume HAVING bytes != 0 ORDER BY volume")
        .expect("prepare");
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).expect("query").collect::<rusqlite::Result<_>>().expect("rows")
}

/// What's stored on each volume is a running total, kept as blocks are
/// put and lost and as accounts' holdings of them change, so it's never
/// counted by looking at every block; it comes to what such a look finds.
#[test]
fn whats_stored_is_counted_as_it_changes() {
    let mut router = router();
    extra(&mut router, "usb");
    router.load_volumes(&capacities(Some(1000), &[("usb", 1000)]));
    let leaves: Vec<Block> = (0..6u8).map(|i| raw(&vec![i; 40 + usize::from(i)])).collect();
    for leaf in &leaves {
        put(&router, leaf);
    }
    assert_eq!(counted(&router), scanned(&router));
    assert_eq!(counted(&router).iter().map(|&(_, bytes)| bytes).sum::<i64>(), (40..46).sum::<i64>());
    router.lose(leaves[0].cid().multihash()).expect("lose");
    assert_eq!(counted(&router), scanned(&router), "lost");
    let id: i64 = router.db.conn().query_row("SELECT id FROM multihashes WHERE multihash = ?1", [leaves[1].cid().multihash().to_bytes()], |row| row.get(0)).expect("id");
    let conn = router.db.conn();
    conn.execute("INSERT INTO holdings (uid, block, since, size) VALUES (4242, ?1, 0, 500)", [id]).expect("another's, said bigger");
    assert_eq!(counted(&router), scanned(&router), "another's holding");
    conn.execute("UPDATE holdings SET size = 7 WHERE uid = 4242 AND block = ?1", [id]).expect("smaller");
    assert_eq!(counted(&router), scanned(&router), "changed");
    conn.execute("UPDATE holdings SET size = 900 WHERE uid = 4242 AND block = ?1", [id]).expect("bigger");
    conn.execute("DELETE FROM holdings WHERE uid != 4242 AND block = ?1", [id]).expect("ours gone");
    assert_eq!(counted(&router), scanned(&router), "ours gone");
    conn.execute("DELETE FROM holdings WHERE block = ?1", [id]).expect("all gone");
    assert_eq!(counted(&router), scanned(&router), "all gone");
    // Counted again from scratch, it's the same
    let before = counted(&router);
    router.count_stored().expect("count");
    assert_eq!(counted(&router), before);
    router.measure().expect("measure");
    let stored: u64 = router.filesystems().expect("filesystems").iter().map(Filesystem::stored).sum();
    assert_eq!(i64::try_from(stored).ok(), Some(before.iter().map(|&(_, bytes)| bytes).sum()));
}

/// A store that notes, as each block's put in it, whether the catalog had
/// a transaction open: on a remote volume each put is an upload.
struct Watched {
    inner: RawStore,
    catalog: Db,
    puts: Rc<std::cell::Cell<usize>>,
    in_transaction: Rc<std::cell::Cell<usize>>,
}

impl BlockIndex for Watched {
    fn has(&self, key: Key<'_>) -> Result<bool> { self.inner.has(key) }
    fn keys(&self) -> Result<Vec<Multihash>> { self.inner.keys() }
}

impl BlockSource for Watched {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> { self.inner.get(key) }
}

impl BlockStore for Watched {
    fn put(&self, block: &Block) -> Result<Put> {
        self.puts.set(self.puts.get().saturating_add(1));
        if !self.catalog.conn().is_autocommit() {
            self.in_transaction.set(self.in_transaction.get().saturating_add(1));
        }
        self.inner.put(block)
    }
}

impl Store for Watched {
    fn name(&self) -> &'static str { self.inner.name() }
    fn remove(&self, key: Key<'_>) -> Result<Option<u64>> { self.inner.remove(key) }
}

/// A block copied to another volume, and the claims that go along, are
/// put there with no transaction open, to be recorded after: on Drive,
/// claims put inside one held every other writer for minutes.
#[test]
fn whats_copied_to_a_volume_is_put_with_no_transaction_open() {
    let db = Db::memory().expect("db");
    let mut catalog = Catalog::standard(db.clone()).expect("router");
    let (puts, in_transaction) = (Rc::new(std::cell::Cell::new(0)), Rc::new(std::cell::Cell::new(0)));
    let theirs = Db::memory().expect("db");
    let watched = Watched { inner: RawStore::open(theirs.clone()).expect("raw"), catalog: db, puts: puts.clone(), in_transaction: in_transaction.clone() };
    let volume = Volume::sqlite("remote", theirs, vec![Box::new(watched)]).expect("volume");
    catalog.add("remote", volume).expect("add");
    catalog.load_volumes(&capacities(Some(1000), &[("remote", 1000)]));
    let leaf = raw(b"a leaf");
    put(&catalog, &leaf);
    let data = crate::dagcbor::to_vec(&crate::model::Ipld::List(vec![crate::model::Ipld::Link(leaf.cid().clone().into())])).expect("encode");
    let structure = Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), data.into());
    put(&catalog, &structure);
    let keep = Claim::Keep(crate::claim::Keep::new(vec![structure.cid().clone().into(), raw(b"elsewhere").cid().clone().into()]).expect("keep")).block();
    put(&catalog, &keep);
    let key = structure.cid().multihash();
    let f = catalog.second_for(key, 100, 1.0).expect("second").expect("somewhere");
    assert!(catalog.copy_onto(key, f).expect("copy"));
    assert_eq!(on(&catalog, &structure), ["db", "remote"]);
    assert_eq!(on(&catalog, &keep), ["db", "remote"], "its claim went along");
    assert_eq!(puts.get(), 2, "the block and its claim");
    assert_eq!(in_transaction.get(), 0, "none put with a transaction open");
}

/// A leaf put where space costs least, on another volume, is written there
/// with no transaction open, to be recorded after: on Drive, blocks pushed
/// to a node were uploaded one at a time with the write lock held.
#[test]
fn a_leaf_is_put_on_another_volume_with_no_transaction_open() {
    let db = Db::memory().expect("db");
    let mut catalog = Catalog::standard(db.clone()).expect("router");
    let (puts, in_transaction) = (Rc::new(std::cell::Cell::new(0)), Rc::new(std::cell::Cell::new(0)));
    let theirs = Db::memory().expect("db");
    let watched = Watched { inner: RawStore::open(theirs.clone()).expect("raw"), catalog: db, puts: puts.clone(), in_transaction: in_transaction.clone() };
    let volume = Volume::sqlite("remote", theirs, vec![Box::new(watched)]).expect("volume");
    catalog.add("remote", volume).expect("add");
    catalog.load_volumes(&capacities(Some(1000), &[("remote", 1_000_000)]));
    let leaf = raw(&[7; 100]);
    put(&catalog, &leaf);
    assert_eq!(on(&catalog, &leaf), ["remote"], "where space costs least");
    assert_eq!(puts.get(), 1);
    assert_eq!(in_transaction.get(), 0, "put with no transaction open");
    // Put again, it's where it was
    put(&catalog, &leaf);
    assert_eq!(on(&catalog, &leaf), ["remote"]);
}

/// Leaves pushed together, bound for a volume where writing's slow, are
/// written there by an upload any thread can run, holding nothing of the
/// catalog, and recorded once it's done: written in the node's own thread,
/// a push to a node whose space costs least on Google Drive held it up to
/// 28 s.
#[test]
fn leaves_are_uploaded_apart_from_the_catalog() {
    let scratch = crate::testutil::Scratch::new("room-upload");
    let mut catalog = Catalog::standard(Db::memory().expect("db")).expect("router");
    catalog.add_volume("remote", &scratch.path().join("remote")).expect("add");
    catalog.load_volumes(&capacities(Some(1000), &[("remote", 1_000_000)]));
    let leaves: Vec<Block> = (0..5u8).map(|i| raw(&[i; 100])).collect();
    let structure = Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), crate::dagcbor::to_vec(&crate::model::Ipld::List(leaves.iter().map(|leaf| crate::model::Ipld::Link(leaf.cid().clone().into())).collect())).expect("encode").into());
    let mut putting: Vec<(&Block, CidVersion)> = leaves.iter().map(|leaf| (leaf, CidVersion::V1)).collect();
    putting.push((&structure, CidVersion::V1));
    let (placed, upload) = catalog.start_putting(&putting.iter().map(|&(block, _)| block).collect::<Vec<_>>()).expect("start");
    // Blobs in the volume's shards
    let remote = scratch.path().join("remote");
    let written = || super::files_under(&remote).iter().filter(|blob| blob.extension().is_some_and(|extension| extension == "data")).count();
    assert_eq!(written(), 0, "nothing's written till the upload's run");
    // Run in a thread of its own, as only what holds nothing of the catalog can be
    let uploaded = std::thread::spawn(move || upload.run()).join().expect("upload");
    assert_eq!(written(), 5);
    assert!(on(&catalog, leaves.first().expect("a leaf")).is_empty(), "nor recorded till it's back");
    let stores = catalog.put_uploaded(&putting, placed, uploaded).expect("put");
    assert_eq!(stores.len(), 6);
    for leaf in &leaves {
        assert_eq!(on(&catalog, leaf), ["remote"]);
    }
    assert_eq!(on(&catalog, &structure), ["db"], "structure stays with the catalog");
    // Put again, there's nothing to upload
    let (_, upload) = catalog.start_putting(&putting.iter().map(|&(block, _)| block).collect::<Vec<_>>()).expect("start");
    assert!(upload.is_empty());
}
