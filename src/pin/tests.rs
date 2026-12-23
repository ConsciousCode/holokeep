use std::fs;
use std::path::Path;

use super::{look, size};
use crate::cid::{AnyCid, CidRef as _, CidVersion};
use crate::config::Capacity;
use crate::import::Importer;
use crate::keys::Key;
use crate::model::Link;
use crate::store::Capacities;
use crate::store::{BlockIndex as _, BlockSource as _, Catalog};
use crate::testutil::Scratch;

/// A folder of `files` files of `each` bytes, imported: its root.
fn folder(catalog: &mut Catalog, at: &Path, files: usize, each: usize) -> Link {
    fs::create_dir_all(at).expect("mkdir");
    for i in 0..files {
        let mut bytes = at.as_os_str().as_encoded_bytes().to_vec();
        bytes.resize(each, u8::try_from(i).expect("few"));
        fs::write(at.join(format!("{i}")), bytes).expect("write");
    }
    let importer = Importer { hidden: true, ..Importer::default() };
    AnyCid::V1(importer.add_path(at, catalog, &mut |_, _| {}).expect("import").expect("root").cid)
}

fn stated(catalog: &mut Catalog, bytes: u64) {
    catalog.load_volumes(&Capacities { own: Some(Capacity::Bytes(bytes)), volumes: std::collections::BTreeMap::new() });
}

#[test]
fn pins_are_held_oldest_first_within_the_capacity_and_what_they_lack_is_found() {
    let scratch = Scratch::new("pins");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let me = catalog.signer().map(Key::id).expect("a key");
    let (first, second) = (folder(&mut catalog, &scratch.path().join("first"), 3, 1000), folder(&mut catalog, &scratch.path().join("second"), 6, 1000));
    let leaf = |root: &Link| crate::export::list(&catalog, root).expect("list").into_iter().next().expect("a file").cid;
    let (first_leaf, second_leaf) = (leaf(&first), leaf(&second));

    // Pinned elsewhere, or kept only, it's nothing to this machine
    let elsewhere = Key::generate().expect("key").id();
    catalog.keep_on(&second, None, std::slice::from_ref(&elsewhere)).expect("pin");
    catalog.keep(&first).expect("keep");
    let (first_size, second_size) = (size(&catalog, std::slice::from_ref(&first)).expect("size"), size(&catalog, std::slice::from_ref(&second)).expect("size"));
    assert!((3000..3500).contains(&first_size) && (6000..6700).contains(&second_size), "{first_size} {second_size}");
    assert_eq!(look(&catalog).expect("look").held, 0);
    assert!(!catalog.pinned_on(first_leaf.multihash(), &me).expect("pinned"));

    // Pinned here, what fits is held, oldest first
    stated(&mut catalog, 8000);
    catalog.keep_on(&first, None, std::slice::from_ref(&me)).expect("pin");
    let second_pin = catalog.keep_on(&second, None, std::slice::from_ref(&me)).expect("pin");
    let looked = look(&catalog).expect("look");
    assert_eq!((looked.held, looked.capacity), (1, Some(8000)));
    assert_eq!(looked.refused, [(second_pin, second_size, first_size)], "the later one's refused");
    assert!(catalog.pinned_on(first_leaf.multihash(), &me).expect("pinned"));
    assert!(!catalog.pinned_on(second_leaf.multihash(), &me).expect("pinned"), "refused, so not held");
    assert!(!catalog.pinned_on(first_leaf.multihash(), &elsewhere).expect("pinned"), "that one's own say");
    stated(&mut catalog, 20_000);
    assert_eq!(look(&catalog).expect("look").held, 2, "room for both");
    assert!(catalog.pinned_on(second_leaf.multihash(), &me).expect("pinned"));

    // What a pin keeps that isn't here is found to fetch, its size guessed
    let mut other = Catalog::open_repo(&scratch.path().join("other")).expect("catalog");
    let away = folder(&mut other, &scratch.path().join("away"), 4, 1000);
    catalog.keep_on(&away, None, std::slice::from_ref(&me)).expect("pin");
    assert_eq!(look(&catalog).expect("look").refused.len(), 1, "of no size known yet, it's guessed too big for what's left");
    stated(&mut catalog, 1 << 20);
    assert_eq!(look(&catalog).expect("look").lacking, std::slice::from_ref(&away), "the root, by the CID its pin names");
    let root = crate::block::Block::verify(crate::cid::Cidv1::from(away.clone()), other.get(away.multihash()).expect("get").expect("root").into()).expect("block");
    catalog.put_block(&root, CidVersion::V1).expect("put");
    assert!((4000..4500).contains(&size(&catalog, std::slice::from_ref(&away)).expect("size")), "as the directory says");
    let mut lacking: Vec<String> = look(&catalog).expect("look").lacking.iter().map(ToString::to_string).collect();
    let mut leaves: Vec<String> = crate::export::list(&other, &away).expect("list").into_iter().map(|entry| entry.cid.to_string()).collect();
    lacking.sort();
    leaves.sort();
    assert_eq!(lacking, leaves);
    assert!(leaves.iter().all(|leaf| !catalog.has(leaf.parse::<Link>().expect("cid").multihash()).expect("has")));
}

#[test]
fn a_pin_naming_this_machine_s_node_is_this_machine_s_though_its_account_signs_with_another_key() {
    let scratch = Scratch::new("pins-machine");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let root = folder(&mut catalog, &scratch.path().join("pinned"), 2, 1000);
    let machine = Key::generate().expect("key").id();
    catalog.keep_on(&root, None, std::slice::from_ref(&machine)).expect("pin");
    assert_eq!(look(&catalog).expect("look").held, 0, "not known as this machine's yet");
    assert!(!catalog.pinned_here(root.multihash()).expect("pinned"));

    catalog.set_machine(machine.clone());
    assert_eq!(catalog.mine().first(), Some(&machine), "the node's key first");
    assert_eq!(look(&catalog).expect("look").held, 1);
    assert!(catalog.pinned_here(root.multihash()).expect("pinned"));
}
