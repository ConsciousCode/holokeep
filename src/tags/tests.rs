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
        let mut found: Vec<String> = named(&catalog, &members(&catalog, query).expect("members"), &hints(&catalog, query).expect("hints")).expect("named").into_iter().map(|(name, _)| String::from_utf8(name).expect("utf-8")).collect();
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
    let (mut catalog, cids) = hoard(&scratch, &[("a/photo.jpg", "one"), ("b/photo.jpg", "two"), ("c/photo.jpg", "two"), ("c/other", "six"), ("d/best.jpg", "two"), ("e/.hidden", "three"), ("f/README", "four"), ("g/README", "five")]);
    let cid = |path: &str| cids.get(path).expect("file").clone();
    let no_hints = Hints::new();
    let mark = |cid: &Link| {
        let digest = cid.digest_ref().to_vec();
        multibase::Base::Base32Lower.encode(digest).get(..8).expect("mark").to_owned()
    };
    let known = |cid: &Link| catalog.claims().expect("claims").known_since(cid.multihash()).expect("known").expect("known of");
    // Of those alike, the one known first keeps the name
    let (first, then) = if known(&cid("a/photo.jpg")) < known(&cid("b/photo.jpg")) { ("a/photo.jpg", "b/photo.jpg") } else { ("b/photo.jpg", "a/photo.jpg") };
    let (first_readme, then_readme) = if known(&cid("f/README")) < known(&cid("g/README")) { ("f/README", "g/README") } else { ("g/README", "f/README") };
    let all: Vec<Link> = ["b/photo.jpg", "a/photo.jpg", "e/.hidden", "f/README", "g/README"].iter().map(|path| cid(path)).collect();
    let named = named(&catalog, &all, &no_hints).expect("named");
    let name_of = |path: &str| named.iter().find(|(_, block)| *block == cid(path)).map(|(name, _)| String::from_utf8(name.clone()).expect("utf-8")).expect("named");
    // "two" is photo.jpg in two directories (b and c are told apart by
    // what else c has) and best.jpg in one, so photo.jpg, which "one" is
    // too: the one known first keeps it, the other is told apart by the
    // start of its hash, before the extension
    assert_eq!(name_of(first), "photo.jpg");
    assert_eq!(name_of(then), format!("photo~{}.jpg", mark(&cid(then))));
    assert_eq!(name_of("e/.hidden"), ".hidden", "a dot at the start is no extension");
    assert_eq!(name_of(first_readme), "README");
    assert_eq!(name_of(then_readme), format!("README~{}", mark(&cid(then_readme))));

    // One that comes later renames none already named
    let later = scratch.path().join("later");
    std::fs::create_dir_all(&later).expect("mkdir");
    std::fs::write(later.join("photo.jpg"), "seven").expect("write");
    let importer = Importer { hidden: true, ..Importer::default() };
    let later_dir = AnyCid::V1(importer.add_path(&later, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    let seven = crate::export::list(&catalog, &later_dir).expect("list").into_iter().next().expect("there").cid;
    let with_later = super::named(&catalog, &[cid(first), seven.clone()], &no_hints).expect("named");
    assert_eq!(with_later, [(b"photo.jpg".to_vec(), cid(first)), (format!("photo~{}.jpg", mark(&seven)).into_bytes(), seven)]);

    // Found by its name, its CID, its mark whatever the rest, or any name
    // a directory gives it
    let found = |name: &str| entry(&catalog, &all, &no_hints, name.as_bytes()).expect("entry");
    for path in ["a/photo.jpg", "b/photo.jpg", "e/.hidden", "f/README"] {
        assert_eq!(found(&name_of(path)), Some(cid(path)), "{path}");
        assert_eq!(found(&cid(path).to_string()), Some(cid(path)), "{path}");
    }
    assert_eq!(found(&format!("photo~{}.jpg", mark(&cid(first)))), Some(cid(first)), "marked though listed plain");
    assert_eq!(found(&format!("anything~{}", mark(&cid("f/README")))), Some(cid("f/README")));
    assert_eq!(found("best.jpg"), Some(cid("b/photo.jpg")), "as d names it");
    assert_eq!(found(&cid("d/best.jpg").to_string()), Some(cid("b/photo.jpg")), "the same block");
    assert_eq!(found(&format!("photo~{}.jpg", mark(&cid("c/other")))), None, "a mark of none here");
    assert_eq!(found("other"), None);

    // What no directory here names is named by its CID
    let loose = AnyCid::V1(crate::block::Block::hash(crate::cid::Cidv1Spec::default(), b"loose".as_slice().into()).cid().clone());
    assert_eq!(super::named(&catalog, std::slice::from_ref(&loose), &no_hints).expect("named"), [(loose.to_string().into_bytes(), loose)]);
}

/// Collections are the folders of what's tagged `collections`: `@name`
/// in a query is what's right in one, an anchor mounted there by what it
/// is, named as the collection names it; and which hold a block is found
/// from the block.
#[test]
fn a_collection_is_a_folder_of_what_s_tagged_collections() {
    let scratch = Scratch::new("tags-collections");
    let (mut catalog, cids) = hoard(&scratch, &[("games/zelda.iso", "z"), ("games/metroid.iso", "m"), ("notes/games.md", "n"), ("music/song.flac", "s")]);
    let cid = |path: &str| cids.get(path).expect("file").clone();
    tag(&catalog, &cid("games/zelda.iso"), &["game", "ngc"]);
    tag(&catalog, &cid("games/metroid.iso"), &["game"]);
    tag(&catalog, &cid("notes/games.md"), &["game"]);
    let importer = Importer { hidden: true, ..Importer::default() };
    let mut import = |dir: &Path| AnyCid::V1(importer.add_path(dir, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    // An album that's an anchor of its own, holding the note
    let album = scratch.path().join("album");
    std::fs::create_dir_all(&album).expect("mkdir");
    std::fs::write(album.join("games.md"), "n").expect("write");
    let album_value = import(&album);
    // What holds collections, an anchor, mounted anywhere or nowhere
    let shelf = scratch.path().join("shelf");
    std::fs::create_dir_all(shelf.join("gamecube")).expect("mkdir");
    std::fs::write(shelf.join("gamecube/zelda.iso"), "z").expect("write");
    std::fs::write(shelf.join("gamecube/the best one.iso"), "m").expect("write");
    let shelf_value = import(&shelf);
    // And a friend's, a folder as it is, adding to gamecube
    let other = scratch.path().join("other");
    std::fs::create_dir_all(other.join("gamecube")).expect("mkdir");
    std::fs::write(other.join("gamecube/song.flac"), "s").expect("write");
    let other_value = import(&other);
    let album_anchor = catalog.new_anchor().expect("anchor");
    catalog.set_anchor(&album_anchor, &album_value).expect("set");
    let shelf_anchor = catalog.new_anchor().expect("anchor");
    catalog.set_anchor(&shelf_anchor, &shelf_value).expect("set");

    let held = |catalog: &Catalog, query: &str| -> Vec<Link> {
        let mut found = members(catalog, query).expect("members");
        found.sort_by_key(Link::to_bytes);
        found
    };
    let sorted = |mut links: Vec<Link>| {
        links.sort_by_key(Link::to_bytes);
        links
    };
    assert!(held(&catalog, "@gamecube").is_empty(), "nothing's tagged collections yet");
    tag(&catalog, &shelf_anchor, &[COLLECTIONS]);
    assert_eq!(held(&catalog, "@gamecube"), sorted(vec![cid("games/zelda.iso"), cid("games/metroid.iso")]));
    assert_eq!(held(&catalog, "@gamecube,-ngc"), [cid("games/metroid.iso")]);
    assert_eq!(held(&catalog, "game,-@gamecube"), [cid("notes/games.md")]);
    let names = |query: &str| -> Vec<String> {
        let mut found: Vec<String> = named(&catalog, &members(&catalog, query).expect("members"), &hints(&catalog, query).expect("hints")).expect("named").into_iter().map(|(name, _)| String::from_utf8(name).expect("utf-8")).collect();
        found.sort();
        found
    };
    assert_eq!(names("@gamecube"), ["the best one.iso", "zelda.iso"], "as the collection names them");
    assert_eq!(names("game"), ["games.md", "metroid.iso", "zelda.iso"], "as directories most often do");
    assert_eq!(names("game,-@gamecube"), ["games.md"]);

    // An anchor mounted in it, by what it is now
    let shelf = scratch.path().join("shelf");
    std::os::unix::fs::symlink(format!("/anchors/{album_anchor}"), shelf.join("notes")).expect("symlink");
    let shelf_value = AnyCid::V1(importer.add_path(&shelf, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    catalog.set_anchor(&shelf_anchor, &shelf_value).expect("set");
    assert_eq!(held(&catalog, "@notes"), [cid("notes/games.md")], "an anchor by what it is");
    assert_eq!(held(&catalog, "ngc+@notes"), sorted(vec![cid("games/zelda.iso"), cid("notes/games.md")]));
    for nothing in ["@nothing", "@", "@gamecube/zelda.iso", "@.."] {
        assert!(held(&catalog, nothing).is_empty(), "{nothing}");
    }
    assert!(is_there(&catalog, "@nothing").expect("there"), "a query, matching nothing");

    tag(&catalog, &other_value, &[COLLECTIONS]);
    assert_eq!(held(&catalog, "@gamecube"), sorted(vec![cid("games/zelda.iso"), cid("games/metroid.iso"), cid("music/song.flac")]), "both add to it");
    assert_eq!(collections_of(&catalog, &cid("games/metroid.iso")).expect("collections"), ["gamecube"]);
    assert_eq!(collections_of(&catalog, &cid("notes/games.md")).expect("collections"), ["notes"]);
    assert!(collections_of(&catalog, &shelf_value).expect("collections").is_empty());
}

#[test]
fn a_tag_under_tags_is_named_as_a_url_writes_what_no_name_can_have() {
    assert_eq!(shown("mime:text/plain").as_deref(), Some("mime:text%2Fplain"));
    assert_eq!(shown("100%/a\0").as_deref(), Some("100%25%2Fa%00"));
    assert_eq!(shown("ext:.tar.gz").as_deref(), Some("ext:.tar.gz"), "most are as they are");
    for none in ["", ".", ".."] {
        assert_eq!(shown(none), None, "{none:?}");
    }
    for tag in ["mime:text/plain", "100%/a\0", "%2F", "plain", "ünï/cödé"] {
        assert_eq!(shown(tag).and_then(|name| unshown(&name)).as_deref(), Some(tag), "{tag}");
    }
    assert_eq!(unshown("a%2fb").as_deref(), Some("a/b"), "either case");
    assert_eq!(unshown("%2C").as_deref(), Some(","));
    for bad in ["%", "%2", "%zz", "%ff"] {
        assert_eq!(unshown(bad), None, "{bad}");
    }
}

#[test]
fn a_name_s_extension_is_its_tag_lowercased_with_what_it_wraps() {
    let ext = |name: &str| extensions(std::ffi::OsStr::new(name));
    assert_eq!(ext("IMG_0042.JPG"), ["ext:.jpg"]);
    assert_eq!(ext("song.mp3"), ["ext:.mp3"]);
    assert_eq!(ext("backup.TAR.GZ"), ["ext:.gz", "ext:.tar.gz"]);
    assert_eq!(ext("syslog.1.gz"), ["ext:.gz", "ext:.1.gz"]);
    assert_eq!(ext("db.sql.bak"), ["ext:.bak", "ext:.sql.bak"]);
    assert_eq!(ext("app.min.js"), ["ext:.js"], "js wraps nothing");
    assert_eq!(ext("notes.gz"), ["ext:.gz"], "wrapping nothing said");
    assert_eq!(ext(".config.gz"), ["ext:.gz"], "a dot at the start is no extension");
    assert_eq!(ext("my file.tar-x.gz"), ["ext:.gz"]);
    // A version's numbers are passed over
    assert_eq!(ext("libogg-3f4a1572.so.0.8.5"), ["ext:.so"]);
    assert_eq!(ext("libfoo.so.1"), ["ext:.so"]);
    assert_eq!(ext("archive.7z.001"), ["ext:.7z"]);
    assert_eq!(ext("archive.tar.gz.1"), ["ext:.gz", "ext:.tar.gz"]);
    assert_eq!(ext("syslog.1.gz"), ["ext:.gz", "ext:.1.gz"], "a wrapper's still a wrapper");
    for none in ["README", ".bashrc", "trailing.", "notes.not an extension", "a.b-c", "", "backup.2024.12.01", "ls.1", "v1.2"] {
        assert!(ext(none).is_empty(), "{none}");
    }
}

/// What `file` says is a type and its kind, and what it reads as text is
/// text too; what it doesn't know is nothing.
#[test]
fn what_file_says_is_a_type_and_its_kind() {
    use super::sniff::{mimes, sniff};
    assert_eq!(mimes("image/png; charset=binary"), ["mime:image/png", "mime:image/*"]);
    assert_eq!(mimes("text/x-c; charset=us-ascii"), ["mime:text/x-c", "mime:text/*"]);
    assert_eq!(mimes("application/json; charset=utf-8"), ["mime:application/json", "mime:application/*", "mime:text/plain", "mime:text/*"]);
    for none in ["application/octet-stream; charset=binary", "inode/x-empty; charset=binary", "cannot open `x' (No such file or directory)", ""] {
        assert!(mimes(none).is_empty(), "{none}");
    }
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0".to_vec();
    assert_eq!(sniff(&[b"some words\n".to_vec(), png, Vec::new()]).expect("file"), [vec!["mime:text/plain", "mime:text/*"], vec!["mime:image/png", "mime:image/*"], vec![]]);
    // More than one `file` is asked of many: each answer's still its own file's
    let many: Vec<Vec<u8>> = (0..9).map(|n| if n % 3 == 0 { b"%PDF-1.4\n".to_vec() } else { b"words\n".to_vec() }).collect();
    let pdfs: Vec<bool> = sniff(&many).expect("file").iter().map(|tags| tags.iter().any(|tag| tag == "mime:application/pdf")).collect();
    assert_eq!(pdfs, (0..9).map(|n| n % 3 == 0).collect::<Vec<_>>());
    assert!(sniff(&[]).expect("none").is_empty());
}

/// Only what's new under its name is looked at; and nothing is where what
/// was there isn't held here, as all of it would seem new.
#[test]
fn what_s_new_is_told_only_from_what_s_held() {
    use super::sniff::fresh;
    let scratch = crate::testutil::Scratch::new("tags-fresh");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let dir = scratch.path().join("dir");
    std::fs::create_dir_all(dir.join("in")).expect("mkdir");
    let mut add = |name: &str, data: &str| {
        std::fs::write(dir.join(name), data).expect("write");
        Link::from(crate::import::Importer::default().add_path(&dir, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid)
    };
    let (first, second) = (add("in/a", "one"), add("in/b", "two"));
    let names = |was: Option<&Link>| {
        let mut names: Vec<String> = fresh(&catalog, was, &second).into_iter().map(|(name, _)| name.display().to_string()).collect();
        names.sort();
        names
    };
    assert_eq!(names(None), ["a", "b"]);
    assert_eq!(names(Some(&first)), ["b"]);
    assert!(names(Some(&second)).is_empty());
    let elsewhere: Link = "bafybeif4hekdjhgrtrwe7j5z6znyki4ghzla2eutcy7nwksdcfcdshamra".parse().expect("cid");
    assert!(names(Some(&elsewhere)).is_empty(), "not held here");
}

/// What's added is noted at once and read later, once; its words are found
/// while it's text, held or linked to; and other text held here is taken up.
#[test]
fn what_s_new_is_read_once_and_its_words_found() {
    use super::reading::{note_new, read_some, settle};
    use std::sync::atomic::AtomicBool;
    let scratch = crate::testutil::Scratch::new("tags-reading");
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let dir = scratch.path().join("dir");
    std::fs::create_dir(&dir).expect("mkdir");
    let files: [(&str, &[u8]); 4] = [("pie.txt", b"Rhubarb and custard, rhubarb again\n"), ("jam.md", b"one rhubarb\n"), ("data.bin", b"\0\x01rhubarb"), ("later", b"rhubarb, tagged elsewhere\n")];
    for (name, data) in files {
        std::fs::write(dir.join(name), data).expect("write");
    }
    let mut added: Vec<(std::path::PathBuf, Link)> = Vec::new();
    let importer = crate::import::Importer::default();
    let root = importer.add_path(&dir, &mut catalog, &mut |path, link| if path.is_file() { added.push((path.to_path_buf(), link.cid.clone().into())) }).expect("import").expect("root");
    catalog.keep(&root.cid.into()).expect("keep");
    let of = |name: &str| added.iter().find(|(path, _)| path.ends_with(name)).expect("added").1.clone();
    let (pie, jam, later) = (of("pie.txt"), of("jam.md"), of("later"));
    let first: Vec<_> = added.iter().filter(|(_, cid)| *cid != later).cloned().collect();

    catalog.batch(|catalog| note_new(catalog, &first)).expect("note");
    assert_eq!(catalog.unread(10).expect("unread").len(), 3);
    let mut words = catalog.words().expect("open").expect("a repo's");
    let found = |words: &crate::store::words::Words, asked: &str, most| words.with_all(&asked.split(' ').map(str::to_owned).collect::<Vec<_>>(), most).expect("found");
    let key = |cid: &Link| crate::cid::CidRef::multihash(cid).to_bytes();
    assert!(found(&words, "rhubarb", 9).is_empty(), "not read yet");
    assert_eq!(read_some(&mut catalog, &mut words).expect("read"), 3);
    assert_eq!(read_some(&mut catalog, &mut words).expect("read"), 0, "once");
    assert_eq!(found(&words, "RHUBARB", 9), [key(&pie), key(&jam)], "what has it most first, and only text");
    assert_eq!(found(&words, "rhubarb", 1), [key(&pie)]);
    assert_eq!(found(&words, "custard rhubarb", 9), [key(&pie)], "every word");
    let phrase = |asked: &str| words.with_all(&[asked.to_owned()], 9).expect("found");
    assert_eq!((phrase("rhubarb and custard"), phrase("custard and rhubarb")), (vec![key(&pie)], Vec::new()), "in a row");
    assert!(found(&words, "rhub", 9).is_empty() && found(&words, "\"-*", 9).is_empty(), "whole words, and no operators");
    assert_eq!(found(&words, "custard,OR", 9).len(), 0, "a word like any other");

    // Tagged by another machine, as what this one's had from it would be
    let text = crate::claim::tag("mime:text/*").expect("tag");
    catalog.tag(&later, &text).expect("tag");
    let stop = AtomicBool::new(false);
    assert_eq!(settle(&catalog, &mut words, &stop).expect("settle"), (1, 0));
    assert_eq!(settle(&catalog, &mut words, &stop).expect("settle"), (0, 0), "in step");
    assert_eq!(found(&words, "elsewhere", 9), [key(&later)]);
    // Trimmed, it's still in its directory here; no longer text, it goes
    assert_eq!(catalog.lose(crate::cid::CidRef::multihash(&later)).expect("lose"), 1);
    assert_eq!(settle(&catalog, &mut words, &stop).expect("settle"), (0, 0));
    catalog.untag(&pie, &text).expect("untag");
    assert_eq!(settle(&catalog, &mut words, &stop).expect("settle"), (0, 1));
    assert_eq!(found(&words, "rhubarb", 9).len(), 2);
    // A file deleted is made again
    drop(words);
    for file in ["words.db", "words.db-wal", "words.db-shm"] {
        let _ = std::fs::remove_file(scratch.path().join("repo").join(file));
    }
    let mut words = catalog.words().expect("open").expect("a repo's");
    assert_eq!(settle(&catalog, &mut words, &stop).expect("settle"), (1, 0), "what's held here");
}
