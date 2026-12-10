use std::path::Path;

use super::*;
use crate::cid::AnyCid;
use crate::import::Importer;
use crate::testutil::Scratch;

/// A repo of files in directories, imported: returning it and each file's
/// CID by its path.
fn hoard(scratch: &Scratch, files: &[(&str, &str)]) -> (Catalog, HashMap<String, Link>) {
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let dir = scratch.path().join("files");
    for (path, data) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, data).expect("write");
    }
    let importer = Importer { hidden: true, ..Importer::default() };
    let root = AnyCid::V1(importer.add_path(&dir, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    let cids = files.iter().map(|(path, _)| {
        let mut found = root.clone();
        for name in Path::new(path) {
            let entries = crate::export::list(&catalog, &found).expect("list");
            found = entries.into_iter().find(|entry| entry.name == name.as_encoded_bytes()).expect("there").cid;
        }
        ((*path).to_owned(), found)
    }).collect();
    (catalog, cids)
}

fn tag(catalog: &Catalog, cid: &Link, tags: &[&str]) {
    for name in tags {
        catalog.tag(cid, &crate::claim::tag(name).expect("tag")).expect("tagged");
    }
}

#[test]
fn a_query_is_a_sum_of_products_and_a_whole_tag_name_wins() {
    let scratch = Scratch::new("tags-query");
    let (catalog, cids) = hoard(&scratch, &[("games/zelda.iso", "z"), ("games/metroid.iso", "m"), ("notes/games.md", "n"), ("music/song.flac", "s")]);
    let cid = |path: &str| cids.get(path).expect("file").clone();
    tag(&catalog, &cid("games/zelda.iso"), &["game", "ngc", "ext:.iso"]);
    tag(&catalog, &cid("games/metroid.iso"), &["game", "ext:.iso"]);
    tag(&catalog, &cid("notes/games.md"), &["game", "note"]);
    tag(&catalog, &cid("music/song.flac"), &["music", "a,b"]);
    let names = |query: &str| -> Vec<String> {
        let mut found: Vec<String> = named(&catalog, &members(&catalog, query).expect("members")).expect("named").into_iter().map(|(name, _)| String::from_utf8(name).expect("utf-8")).collect();
        found.sort();
        found
    };
    assert_eq!(names("game"), ["games.md", "metroid.iso", "zelda.iso"]);
    assert_eq!(names("game,ext:.iso"), ["metroid.iso", "zelda.iso"]);
    assert_eq!(names("game,-ngc,-note"), ["metroid.iso"]);
    assert_eq!(names("ngc+music"), ["song.flac", "zelda.iso"]);
    assert_eq!(names("game,note+music,-ngc"), ["games.md", "song.flac"], ", binds tighter than +");
    assert!(names("music,-a,b").is_empty(), "music, not a, and b: \"a,b\" is a tag only as a whole name");
    assert_eq!(names("a,b"), ["song.flac"], "a whole name that's a tag is that tag");
    assert!(names("game,nothing").is_empty());

    for nonsense in ["-game", "game,", "game,,ngc", "+game", "game+-ngc", "nothing"] {
        assert!(members(&catalog, nonsense).expect("members").is_empty(), "{nonsense}");
    }
    assert!(is_there(&catalog, "game,nothing").expect("there"), "a query is there, matching or not");
    assert!(!is_there(&catalog, "nothing").expect("there"));
    assert!(!is_there(&catalog, "-game").expect("there"));
}

#[test]
fn blocks_are_named_as_directories_name_them_and_told_apart_when_alike() {
    let scratch = Scratch::new("tags-named");
    let (catalog, cids) = hoard(&scratch, &[("a/photo.jpg", "one"), ("b/photo.jpg", "two"), ("c/photo.jpg", "two"), ("c/other", "six"), ("d/best.jpg", "two"), ("e/.hidden", "three"), ("f/README", "four"), ("g/README", "five")]);
    let cid = |path: &str| cids.get(path).expect("file").clone();
    let all: Vec<Link> = ["a/photo.jpg", "b/photo.jpg", "e/.hidden", "f/README", "g/README"].iter().map(|path| cid(path)).collect();
    let named = named(&catalog, &all).expect("named");
    let name_of = |path: &str| named.iter().find(|(_, block)| *block == cid(path)).map(|(name, _)| String::from_utf8(name.clone()).expect("utf-8")).expect("named");
    let end = |path: &str| {
        let text = cid(path).to_string();
        text.get(text.len() - 8..).expect("end").to_owned()
    };
    // "two" is photo.jpg in two directories (b and c are told apart by
    // what else c has) and best.jpg in one, so photo.jpg, which "one" is
    // too: both told apart, before the extension
    assert_eq!(name_of("a/photo.jpg"), format!("photo~{}.jpg", end("a/photo.jpg")));
    assert_eq!(name_of("b/photo.jpg"), format!("photo~{}.jpg", end("b/photo.jpg")));
    assert_eq!(name_of("e/.hidden"), ".hidden", "a dot at the start is no extension");
    assert_eq!(name_of("f/README"), format!("README~{}", end("f/README")));

    // Found by that name or by CID, and nothing else
    for path in ["a/photo.jpg", "e/.hidden"] {
        assert_eq!(entry(&catalog, &all, name_of(path).as_bytes()).expect("entry"), Some(cid(path)));
        assert_eq!(entry(&catalog, &all, cid(path).to_string().as_bytes()).expect("entry"), Some(cid(path)));
    }
    assert_eq!(entry(&catalog, &all, b"photo.jpg").expect("entry"), None);
    assert_eq!(entry(&catalog, &all, cid("d/best.jpg").to_string().as_bytes()).expect("entry"), Some(cid("b/photo.jpg")), "the same block");

    // What no directory here names is named by its CID
    let loose = AnyCid::V1(crate::block::Block::hash(crate::cid::Cidv1Spec::default(), b"loose".as_slice().into()).cid().clone());
    assert_eq!(super::named(&catalog, std::slice::from_ref(&loose)).expect("named"), [(loose.to_string().into_bytes(), loose)]);
}

/// Collections are folders of `collections/` in the root anchor: `@name`
/// in a query is what's right in one, an anchor mounted there by what it
/// is, and which hold a block is found from the block.
#[test]
fn a_collection_is_a_folder_and_at_its_name_is_what_it_holds() {
    let scratch = Scratch::new("tags-collections");
    let (mut catalog, cids) = hoard(&scratch, &[("games/zelda.iso", "z"), ("games/metroid.iso", "m"), ("notes/games.md", "n")]);
    let cid = |path: &str| cids.get(path).expect("file").clone();
    tag(&catalog, &cid("games/zelda.iso"), &["game", "ngc"]);
    tag(&catalog, &cid("games/metroid.iso"), &["game"]);
    tag(&catalog, &cid("notes/games.md"), &["game"]);
    let importer = Importer { hidden: true, ..Importer::default() };
    // An album that's an anchor of its own, holding the note
    let album = scratch.path().join("album");
    std::fs::create_dir_all(&album).expect("mkdir");
    std::fs::write(album.join("games.md"), "n").expect("write");
    let value = AnyCid::V1(importer.add_path(&album, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    let anchor = catalog.new_anchor().expect("anchor");
    catalog.set_anchor(&anchor, &value).expect("set");
    let top = scratch.path().join("top");
    std::fs::create_dir_all(top.join("collections/gamecube")).expect("mkdir");
    std::fs::write(top.join("collections/gamecube/zelda.iso"), "z").expect("write");
    std::fs::write(top.join("collections/gamecube/the best one.iso"), "m").expect("write");
    std::os::unix::fs::symlink(format!("/anchors/{anchor}"), top.join("collections/notes")).expect("symlink");
    let root_value = AnyCid::V1(importer.add_path(&top, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    let root = catalog.root_anchor().expect("root").expect("a root");
    catalog.set_anchor(&root, &root_value).expect("set");

    let held = |query: &str| -> Vec<Link> {
        let mut found = members(&catalog, query).expect("members");
        found.sort_by_key(Link::to_bytes);
        found
    };
    let sorted = |mut links: Vec<Link>| {
        links.sort_by_key(Link::to_bytes);
        links
    };
    assert_eq!(held("@gamecube"), sorted(vec![cid("games/zelda.iso"), cid("games/metroid.iso")]));
    assert_eq!(held("@gamecube,-ngc"), [cid("games/metroid.iso")]);
    assert_eq!(held("game,-@gamecube"), [cid("notes/games.md")]);
    assert_eq!(held("@notes"), [cid("notes/games.md")], "an anchor by what it is");
    assert_eq!(held("ngc+@notes"), sorted(vec![cid("games/zelda.iso"), cid("notes/games.md")]));
    for nothing in ["@nothing", "@", "@gamecube/zelda.iso", "@.."] {
        assert!(held(nothing).is_empty(), "{nothing}");
    }
    assert!(is_there(&catalog, "@nothing").expect("there"), "a query, matching nothing");

    assert_eq!(collections_of(&catalog, &cid("games/metroid.iso")).expect("collections"), ["gamecube"]);
    assert_eq!(collections_of(&catalog, &cid("notes/games.md")).expect("collections"), ["notes"]);
    assert!(collections_of(&catalog, &root_value).expect("collections").is_empty());
}

#[test]
fn a_name_s_extension_is_its_tag_lowercased() {
    let ext = |name: &str| extension(std::ffi::OsStr::new(name));
    assert_eq!(ext("IMG_0042.JPG").as_deref(), Some("ext:.jpg"));
    assert_eq!(ext("backup.tar.gz").as_deref(), Some("ext:.gz"), "only the last");
    assert_eq!(ext("song.mp3").as_deref(), Some("ext:.mp3"));
    for none in ["README", ".bashrc", "trailing.", "notes.not an extension", "a.b-c", ""] {
        assert_eq!(ext(none), None, "{none}");
    }
}
