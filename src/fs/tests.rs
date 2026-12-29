use std::fs;

use super::*;
use crate::cid::AnyCid;
use crate::import::Importer;
use crate::testutil::Scratch;

fn importer() -> Importer {
    Importer { hidden: true, ..Importer::default() }
}

fn add(catalog: &mut Catalog, path: &Path) -> Link {
    AnyCid::V1(importer().add_path(path, catalog, &mut |_, _| {}).expect("import").expect("root").cid)
}

fn write(path: &Path, data: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, data).expect("write");
}

/// A repo whose root names `vault`, a mount point of an anchor of its own,
/// as a directory made at the mount's top is: returning it, the vault's
/// anchor, and where the vault's files are.
fn soup(scratch: &Scratch) -> (Catalog, Link, PathBuf) {
    let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let files = scratch.path().join("vault");
    for (path, data) in [("notes/a.md", "a"), ("notes/b.md", "b"), (".obsidian/app.json", "{}"), ("School/x/y.txt", "y"), ("School/z.txt", "z")] {
        write(&files.join(path), data);
    }
    let value = add(&mut catalog, &files);
    let vault = catalog.new_anchor().expect("anchor");
    catalog.set_anchor(&vault, &value).expect("set");
    let top = scratch.path().join("top");
    fs::create_dir_all(&top).expect("mkdir");
    std::os::unix::fs::symlink(format!("/anchors/{vault}"), top.join("vault")).expect("symlink");
    let root_value = add(&mut catalog, &top);
    let root = catalog.root_anchor().expect("root").expect("a root");
    catalog.set_anchor(&root, &root_value).expect("set");
    (catalog, vault, files)
}

#[test]
fn a_path_is_found_through_mount_points_in_the_anchor_naming_it() {
    let scratch = Scratch::new("fs-locate");
    let (catalog, vault, files) = soup(&scratch);
    let located = locate(&catalog, Path::new("/vault/notes/a.md")).expect("locate");
    assert_eq!((&located.anchor, located.rel.as_path()), (&vault, Path::new("notes/a.md")));
    assert_eq!(located.at, Some(add(&mut Catalog::open_repo(&scratch.path().join("other")).expect("catalog"), &files.join("notes/a.md"))));
    // The same by the anchor's own path, and the mount point itself in the root
    assert_eq!(locate(&catalog, &Path::new("anchors").join(vault.to_string()).join("notes/a.md")).expect("locate"), located);
    let point = locate(&catalog, Path::new("vault")).expect("locate");
    assert_eq!(point.anchor, catalog.root_anchor().expect("root").expect("a root"));
    assert_eq!(mount_point(&catalog, point.at.as_ref().expect("there")).expect("stat"), Some(vault.clone()));

    assert!(locate(&catalog, Path::new("/vault/nothing")).is_err());
    // `..` takes off the name before it, by what's said, as Plan 9 reads it
    assert_eq!(locate(&catalog, Path::new("/vault/notes/../School/./z.txt")).expect("locate").rel, Path::new("School/z.txt"));
    assert_eq!(locate(&catalog, &Path::new("anchors").join(vault.to_string()).join("..").join("..").join("vault")).expect("locate"), point);
    assert!(locate(&catalog, Path::new("vault/../../vault")).is_err(), "above the top");
    assert!(locate(&catalog, Path::new("/cid/bafkqaaa")).is_err());
}

#[test]
fn a_path_under_cid_or_tags_is_found_too_in_no_anchor_until_a_mount_point() {
    let scratch = Scratch::new("fs-find");
    let (catalog, vault, _) = soup(&scratch);
    let root = catalog.anchor_value(&catalog.root_anchor().expect("root").expect("a root")).expect("value").expect("set");
    let value = catalog.anchor_value(&vault).expect("value").expect("set");
    let school = locate(&catalog, Path::new("/vault/School")).expect("locate").at;

    // What's under a CID is of no anchor, but changes nothing to stat
    let found = find(&catalog, &Path::new("cid").join(value.to_string()).join("School")).expect("find");
    assert_eq!((found.anchor, found.at), (None, school.clone()));
    let found = find(&catalog, &Path::new("cid").join(value.to_string())).expect("find");
    assert_eq!((found.anchor, found.at), (None, Some(value.clone())));
    assert!(locate(&catalog, &Path::new("cid").join(value.to_string()).join("School")).is_err(), "nothing to change");
    // Given as `ipfs` takes it, a path beginning with a CID is one under cid/
    for given in [format!("{value}/School"), format!("/ipfs/{value}/School")] {
        assert_eq!(find(&catalog, &soup_path(Path::new(&given))).expect("find").at, school, "{given}");
    }
    assert_eq!(soup_path(Path::new(&format!("{value}@zip/a"))), Path::new("cid").join(format!("{value}@zip/a")));
    assert_eq!(soup_path(Path::new("/ipfs")), Path::new("/ipfs"), "no CID");
    // Through a mount point it's in that anchor
    let found = find(&catalog, &Path::new("cid").join(root.to_string()).join("vault/School")).expect("find");
    assert_eq!((found.anchor, found.rel.as_path(), found.at), (Some(vault.clone()), Path::new("School"), school.clone()));
    // A CID or anchor by its short name, as the mount takes it
    let short = |cid: &Link| crate::store::short::Short(cid).to_string();
    assert_eq!(find(&catalog, &Path::new("cid").join(short(&value)).join("School")).expect("by its end").at.as_ref(), school.as_ref());
    let found = find(&catalog, &Path::new("anchors").join(short(&vault)).join("School")).expect("by its end");
    assert_eq!((found.anchor.as_ref(), found.at.clone()), (Some(&vault), school.clone()));
    assert!(find(&catalog, &Path::new("anchors").join(short(&value))).is_err(), "no anchor");

    // A tagged CID by the tag's name, or the tag's CID
    let tag = crate::claim::tag("term").expect("tag");
    assert!(find(&catalog, &Path::new("tags/term").join(value.to_string())).is_err(), "not tagged yet");
    catalog.tag(&value, &tag).expect("tag");
    for named in ["term".to_owned(), tag.to_string()] {
        let found = find(&catalog, &Path::new("tags").join(named).join(value.to_string()).join("School")).expect("find");
        assert_eq!((found.anchor, found.at), (None, school.clone()));
    }
    assert!(find(&catalog, &Path::new("tags/term").join(root.to_string())).is_err(), "not tagged");
    // By the name it has where it's linked, or in a query; what no
    // directory names, as an anchor's value, by its CID
    catalog.tag(school.as_ref().expect("school"), &tag).expect("tag");
    for tagged in ["tags/term/School", "tags/term,-nothing/School"] {
        assert_eq!(find(&catalog, Path::new(tagged)).expect("find").at, school.clone(), "{tagged}");
    }
    assert!(find(&catalog, Path::new("tags/term/vault")).is_err());
    for nothing in ["cid", "cid/nonsense", "tags", "tags/term"] {
        assert!(find(&catalog, Path::new(nothing)).is_err(), "{nothing}");
    }
}

/// Every file under a directory, by path, as its CID: the tree but for
/// when its directories last changed.
fn tree(catalog: &Catalog, dir: &Link) -> Vec<(PathBuf, Link)> {
    let mut files = Vec::new();
    for entry in export::list(catalog, dir).expect("list") {
        let name = PathBuf::from(String::from_utf8(entry.name).expect("name"));
        if export::stat(catalog, &entry.cid).expect("stat").is_dir() {
            files.extend(tree(catalog, &entry.cid).into_iter().map(|(path, cid)| (name.join(path), cid)));
        } else {
            files.push((name, entry.cid));
        }
    }
    files
}

#[test]
fn a_directory_is_unlinked_in_one_set_and_every_other_name_kept() {
    let scratch = Scratch::new("fs-remove");
    let (mut catalog, vault, files) = soup(&scratch);
    let heads = catalog.anchor_heads(&vault).expect("heads").len();
    let school = locate(&catalog, Path::new("/vault/School")).expect("locate");
    let b = locate(&catalog, Path::new("/vault/notes/b.md")).expect("locate");
    let done = remove(&mut catalog, &[school, b]).expect("remove");
    assert_eq!(done.len(), 1, "one set, of the one anchor");
    assert_eq!(catalog.anchor_heads(&vault).expect("heads").len(), heads);
    // As if the tree were imported without them, dotfiles and all
    fs::remove_dir_all(files.join("School")).expect("rm");
    fs::remove_file(files.join("notes/b.md")).expect("rm");
    let value = catalog.anchor_value(&vault).expect("value").expect("set");
    let imported = add(&mut catalog, &files);
    assert_eq!(tree(&catalog, &value), tree(&catalog, &imported));
    assert!(locate(&catalog, Path::new("/vault/School")).is_err());
    // What something went from says when, and nothing else does
    let at = |rel: &str| locate(&catalog, &Path::new("/vault").join(rel)).expect("locate").at.expect("there");
    let says = |dir: &Link| match export::stat(&catalog, dir).expect("stat") {
        export::Kind::Directory(meta) => meta.time().is_some(),
        _ => false,
    };
    assert!(says(&value) && says(&at("notes")) && !says(&at(".obsidian")));
    assert!(locate(&catalog, Path::new("/vault/.obsidian/app.json")).is_ok());

    // Unlinking the mount point leaves the anchor as it was
    let value = catalog.anchor_value(&vault).expect("value");
    let point = locate(&catalog, Path::new("vault")).expect("locate");
    remove(&mut catalog, &[point]).expect("remove");
    assert!(locate(&catalog, Path::new("vault")).is_err());
    assert_eq!(catalog.anchor_value(&vault).expect("value"), value);
    let anchor_itself = locate(&catalog, &Path::new("anchors").join(vault.to_string())).expect("locate");
    assert!(remove(&mut catalog, &[anchor_itself]).is_err(), "what an anchor is isn't unlinked");
}

#[test]
fn a_directory_promoted_is_an_anchor_mounted_where_it_was() {
    let scratch = Scratch::new("fs-promote");
    let (mut catalog, vault, _) = soup(&scratch);
    let notes = locate(&catalog, Path::new("/vault/notes")).expect("locate");
    let anchor = promote(&mut catalog, &notes).expect("promote");
    assert_eq!(catalog.anchor_value(&anchor).expect("value"), notes.at);
    let point = locate(&catalog, Path::new("/vault/notes")).expect("locate");
    assert_eq!(point.anchor, vault);
    assert_eq!(mount_point(&catalog, point.at.as_ref().expect("there")).expect("stat"), Some(anchor.clone()));
    // What's under it is found in it now
    let a = locate(&catalog, Path::new("/vault/notes/a.md")).expect("locate");
    assert_eq!((&a.anchor, a.rel.as_path()), (&anchor, Path::new("a.md")));
    assert!(promote(&mut catalog, &point).is_err(), "a mount point already");
}

/// A directory, a file or a whole anchor is linked as it is now, from
/// anywhere it's found: named again by its block, nothing copied, and
/// the two names apart from then on.
#[test]
fn a_link_names_what_s_there_now_from_anywhere() {
    let scratch = Scratch::new("fs-link");
    let (mut catalog, vault, _) = soup(&scratch);
    let at = |catalog: &Catalog, path: &str| find(catalog, Path::new(path)).expect("found").at.expect("there");
    let notes = at(&catalog, "vault/notes");
    let linked = link(&mut catalog, Path::new("vault/notes"), Path::new("vault/School/notes"), Linking::AsIs).expect("linked");
    assert_eq!((linked.what.clone(), linked.at.as_path(), linked.by_anchor, linked.anchored), (notes.clone(), Path::new("vault/School/notes"), false, false));
    assert_eq!(at(&catalog, "vault/School/notes"), notes);
    // Apart from then on
    let a = locate(&catalog, Path::new("vault/notes/a.md")).expect("locate");
    remove(&mut catalog, &[a]).expect("remove");
    assert!(find(&catalog, Path::new("vault/School/notes/a.md")).is_ok(), "the link's as it was");

    // From under cid/, and into a directory that's there, by its name
    let school = at(&catalog, "vault/School");
    let from = Path::new("cid").join(school.to_string()).join("x");
    let linked = link(&mut catalog, &from, Path::new("vault/notes"), Linking::AsIs).expect("linked");
    assert_eq!((linked.at.as_path(), linked.by_anchor), (Path::new("vault/notes/x"), false));
    assert_eq!(find(&catalog, Path::new("vault/notes/x/y.txt")).expect("found").at, find(&catalog, Path::new("vault/School/x/y.txt")).expect("found").at);
    // What an anchor is now, by its CID
    let value = catalog.anchor_value(&vault).expect("value").expect("set");
    let linked = link(&mut catalog, &Path::new("cid").join(value.to_string()), Path::new("then"), Linking::AsIs).expect("linked");
    assert_eq!((linked.what, linked.by_anchor), (value.clone(), false));
    assert_eq!(at(&catalog, "then"), value);

    for (from, to) in [("vault/notes/b.md", "vault/School/z.txt"), ("vault/nothing", "vault/elsewhere"), ("vault/notes", "vault/nowhere/notes")] {
        assert!(link(&mut catalog, Path::new(from), Path::new(to), Linking::AsIs).is_err(), "{from} to {to}");
    }
}

/// Linked by its anchor, what's there is the same through both names: a
/// mount point of the anchor it is, as an anchor always is, or of one
/// it's made into.
#[test]
fn a_link_by_anchor_is_a_mount_point_of_one() {
    let scratch = Scratch::new("fs-link-anchor");
    let (mut catalog, vault, _) = soup(&scratch);
    let point = |catalog: &Catalog, path: &str| mount_point(catalog, &find(catalog, Path::new(path)).expect("found").at.expect("there")).expect("stat");
    // A mount point's anchor, or an anchor itself, is linked as it is,
    // asked to or not
    for (from, to, asked) in [(PathBuf::from("vault"), "again", Linking::AsIs), (PathBuf::from("vault"), "too", Linking::ByAnchor), (Path::new("anchors").join(vault.to_string()), "third", Linking::AsIs)] {
        let linked = link(&mut catalog, &from, Path::new(to), asked).expect("linked");
        assert_eq!((&linked.what, linked.by_anchor, linked.anchored), (&vault, true, false), "{to}");
        assert_eq!(point(&catalog, to), Some(vault.clone()), "{to}");
    }

    // A folder's made an anchor, mounted where it was and where it's linked
    let notes = find(&catalog, Path::new("vault/notes")).expect("found").at;
    let linked = link(&mut catalog, Path::new("vault/notes"), Path::new("vault/School/notes"), Linking::ByAnchor).expect("linked");
    assert!(linked.by_anchor && linked.anchored);
    assert_eq!(catalog.anchor_value(&linked.what).expect("value"), notes);
    assert_eq!((point(&catalog, "vault/notes"), point(&catalog, "vault/School/notes")), (Some(linked.what.clone()), Some(linked.what.clone())));
    let a = locate(&catalog, Path::new("vault/School/notes/a.md")).expect("locate");
    assert_eq!(a.anchor, linked.what);
    remove(&mut catalog, &[a]).expect("remove");
    assert!(find(&catalog, Path::new("vault/notes/a.md")).is_err(), "gone through both names");

    // What's under cid/ has no anchor to follow
    let school = find(&catalog, Path::new("vault/School")).expect("found").at.expect("there");
    assert!(link(&mut catalog, &Path::new("cid").join(school.to_string()), Path::new("vault/s"), Linking::ByAnchor).is_err());
    assert!(find(&catalog, Path::new("vault/s")).is_err());
}

/// A snapshot of an anchor, or of a mount point, names what it is now,
/// and stays that as the anchor changes.
#[test]
fn a_snapshot_of_an_anchor_is_what_it_is_now() {
    let scratch = Scratch::new("fs-link-snapshot");
    let (mut catalog, vault, _) = soup(&scratch);
    let value = catalog.anchor_value(&vault).expect("value").expect("set");
    for (from, to) in [(PathBuf::from("vault"), "then"), (Path::new("anchors").join(vault.to_string()), "vault/then")] {
        let linked = link(&mut catalog, &from, Path::new(to), Linking::Snapshot).expect("linked");
        assert_eq!((&linked.what, linked.by_anchor, linked.anchored), (&value, false, false), "{to}");
        let at = find(&catalog, Path::new(to)).expect("found").at.expect("there");
        assert_eq!((mount_point(&catalog, &at).expect("stat"), at), (None, value.clone()), "{to}");
    }
    let a = locate(&catalog, Path::new("vault/notes/a.md")).expect("locate");
    remove(&mut catalog, &[a]).expect("remove");
    assert!(find(&catalog, Path::new("then/notes/a.md")).is_ok(), "as it was");
    // What isn't an anchor is linked as it is anyway
    let notes = find(&catalog, Path::new("vault/notes")).expect("found").at;
    assert_eq!(Some(link(&mut catalog, Path::new("vault/notes"), Path::new("notes"), Linking::Snapshot).expect("linked").what), notes);
    // An anchor that's nothing yet has nothing to snapshot
    let empty = catalog.new_anchor().expect("anchor");
    assert!(link(&mut catalog, &Path::new("anchors").join(empty.to_string()), Path::new("nothing"), Linking::Snapshot).is_err());
}

/// A path under a mount is what's below it, once each `..` has taken off
/// the name before it, wherever that leads.
#[test]
fn a_path_given_is_the_soups_once_its_dot_dots_are_taken_off() {
    assert_eq!(lexical(Path::new("/m/soup/a/../b/./c")), Path::new("/m/soup/b/c"));
    assert_eq!(lexical(Path::new("/m/../../soup")), Path::new("/soup"), "the top's own `..` is itself");
    assert_eq!(lexical(Path::new("a/../../b")), Path::new("../b"), "kept, to be refused");
    let mounts = [PathBuf::from("/m/soup")];
    assert_eq!(below(&mounts, Path::new("/m/soup/a/../b")), Some(PathBuf::from("b")));
    assert_eq!(below(&mounts, Path::new("/m/soup/../soup/b")), Some(PathBuf::from("b")));
    assert_eq!(below(&mounts, Path::new("/m/soup/../x")), None, "out of the mount");
}

/// A block's found by its file's path as it is now, from a piece of the
/// file up through every anchor's mount; not by those of older versions of
/// the directories above, unless there's none now.
#[test]
fn a_block_is_named_by_the_paths_its_file_has_now() {
    use crate::store::names::Standing;
    let scratch = Scratch::new("fs-names");
    let (mut catalog, vault, files) = soup(&scratch);
    // Big enough to be pieces, each its own
    let big: String = (0..60_000).map(|n: u32| n.to_string() + "\n").collect();
    write(&files.join("notes/big.txt"), &big);
    let pieces = Importer { chunk_size: 100_000, ..importer() };
    let set = |catalog: &mut Catalog, files: &Path| {
        let value = AnyCid::V1(pieces.add_path(files, catalog, &mut |_, _| {}).expect("import").expect("root").cid);
        catalog.set_anchor(&vault, &value).expect("set");
    };
    set(&mut catalog, &files);
    let leaves = |catalog: &Catalog, path: &str| -> Vec<Link> {
        let cid = find(catalog, Path::new(path)).expect("find").at.expect("there");
        let links = crate::links::links(cid.codec(), catalog.get_block(&cid).expect("get").expect("here").data()).expect("links");
        if links.is_empty() { vec![cid] } else { links }
    };
    let names = |catalog: &Catalog, cid: &Link| -> Vec<(String, Standing)> {
        catalog.names_of([cid.multihash()]).expect("names").remove(0).into_iter().map(|(path, standing)| (path.display().to_string(), standing)).collect()
    };
    let one = |path: &str, standing| vec![(path.to_owned(), standing)];
    let (a, b, piece) = (leaves(&catalog, "vault/notes/a.md").remove(0), leaves(&catalog, "vault/notes/b.md").remove(0), leaves(&catalog, "vault/notes/big.txt").remove(2));
    assert_eq!(names(&catalog, &a), one("vault/notes/a.md", Standing::Now));
    assert_eq!(names(&catalog, &piece), one("vault/notes/big.txt", Standing::Now));
    // An anchor's value is where it's mounted, as it is now
    let value = catalog.anchor_value(&vault).expect("value").expect("set");
    assert_eq!(names(&catalog, &value), one("vault", Standing::Now));

    // Of older versions, and of what's gone, with another beside them as it was
    write(&files.join("notes/a.md"), "another a");
    fs::remove_file(files.join("notes/b.md")).expect("remove");
    set(&mut catalog, &files);
    assert_eq!(names(&catalog, &a), one("vault/notes/a.md", Standing::Older));
    assert_eq!(names(&catalog, &b), one("vault/notes/b.md", Standing::Gone));
    assert_eq!(names(&catalog, &piece), one("vault/notes/big.txt", Standing::Now));

    // Mounted somewhere else since, it's where it's mounted now
    let top = scratch.path().join("top");
    fs::create_dir_all(top.join("kept")).expect("mkdir");
    fs::rename(top.join("vault"), top.join("kept/safe")).expect("rename");
    let moved = add(&mut catalog, &top);
    let root = catalog.root_anchor().expect("root").expect("a root");
    catalog.set_anchor(&root, &moved).expect("set");
    assert_eq!(names(&catalog, &piece), one("kept/safe/notes/big.txt", Standing::Now));

    // In two places, it's both
    fs::copy(files.join("notes/big.txt"), files.join("copy.txt")).expect("copy");
    set(&mut catalog, &files);
    assert_eq!(names(&catalog, &piece), [("kept/safe/copy.txt".to_owned(), Standing::Now), ("kept/safe/notes/big.txt".to_owned(), Standing::Now)]);

    // An anchor mounted nowhere is under `anchors/`, and what's in none
    // under `cid/`, by the CID of what has it that nothing links to
    let loose = catalog.new_anchor().expect("anchor");
    let alone = scratch.path().join("alone");
    write(&alone.join("c.txt"), "alone");
    let value = add(&mut catalog, &alone);
    let c = leaves(&catalog, &format!("cid/{value}/c.txt")).remove(0);
    assert!(names(&catalog, &c).is_empty(), "on its way out, kept by nothing");
    catalog.keep(&value).expect("keep");
    assert_eq!(names(&catalog, &c), one(&format!("cid/{value}/c.txt"), Standing::Loose));
    assert!(names(&catalog, &value).is_empty(), "a top is no name of itself");
    catalog.set_anchor(&loose, &value).expect("set");
    assert_eq!(names(&catalog, &leaves(&catalog, &format!("cid/{value}/c.txt")).remove(0)), one(&format!("anchors/{loose}/c.txt"), Standing::Now));
    // Nor is it said to be there where it's somewhere mounted as well
    fs::copy(alone.join("c.txt"), files.join("c.txt")).expect("copy");
    set(&mut catalog, &files);
    assert_eq!(names(&catalog, &leaves(&catalog, &format!("cid/{value}/c.txt")).remove(0)), one("kept/safe/c.txt", Standing::Now));
}

#[test]
fn mountinfo_paths_are_unescaped() {
    assert_eq!(unescape(r"/home/me/my\040soup"), PathBuf::from("/home/me/my soup"));
    assert_eq!(unescape(r"/plain"), PathBuf::from("/plain"));
    assert_eq!(unescape(r"/odd\0"), PathBuf::from(r"/odd\0"));
}

/// Write a file into an anchor's value at a path, in a set after these
/// of its sets (every head, if none are said): returning the set and
/// what the file is.
fn put(catalog: &mut Catalog, scratch: &Scratch, anchor: &Link, rel: &str, data: &str, after: Option<Vec<Link>>) -> (Link, Link) {
    let file = scratch.path().join("put");
    write(&file, data);
    let cid = add(catalog, &file);
    let base = after.as_ref().map_or_else(
        || catalog.anchor_value(anchor).expect("value"),
        |after| after.first().map(|set| catalog.sets_of(anchor).expect("sets").into_iter().find(|(s, ..)| s == set).expect("set").1),
    );
    let value = catalog.edit_value(base, &Marks::from([(PathBuf::from(rel), Some((cid.clone(), u64::try_from(data.len()).expect("len"))))])).expect("edit");
    let set = after.map_or_else(|| catalog.set_anchor(anchor, &value), |after| catalog.set_anchor_after(anchor, &value, &after));
    (set.expect("set"), cid)
}

fn changes(versions: &[Version]) -> Vec<(Change, Option<Link>)> {
    versions.iter().map(|version| (version.change, if let Was::There(cid, _) = &version.was { Some(cid.clone()) } else { None })).collect()
}

#[test]
fn a_paths_log_is_the_sets_that_changed_it_whatever_else_they_changed() {
    let scratch = Scratch::new("fs-log");
    let (mut catalog, vault, _) = soup(&scratch);
    let first = locate(&catalog, Path::new("/vault/notes/a.md")).expect("locate").at;
    let (_, second) = put(&mut catalog, &scratch, &vault, "notes/a.md", "a2", None);
    put(&mut catalog, &scratch, &vault, "notes/b.md", "b2", None);
    let a = locate(&catalog, Path::new("/vault/notes/a.md")).expect("locate");
    remove(&mut catalog, &[a]).expect("remove");
    // Gone, it's still logged, by its directory
    assert_eq!(logged(&catalog, Path::new("/vault/notes/a.md")).expect("logged"), (vault.clone(), PathBuf::from("notes/a.md")));
    let (_, third) = put(&mut catalog, &scratch, &vault, "notes/a.md", "a3", None);

    let (anchor, rel) = logged(&catalog, Path::new("/vault/notes/a.md")).expect("logged");
    let versions = log(&catalog, &anchor, &rel).expect("log");
    assert_eq!(changes(&versions), [(Change::Added, first), (Change::Changed, Some(second)), (Change::Removed, None), (Change::Added, Some(third))]);
    assert!(versions.windows(2).all(|pair| pair.first().map(|v| v.at) < pair.get(1).map(|v| v.at)), "oldest first");
    assert_eq!(versions.iter().map(|version| version.head).collect::<Vec<_>>(), [false, false, false, true]);

    // A mount point's is its anchor's, every set that changed it at all
    let (anchor, rel) = logged(&catalog, Path::new("/vault")).expect("logged");
    assert_eq!((&anchor, rel.as_os_str().is_empty()), (&vault, true));
    assert_eq!(log(&catalog, &anchor, &rel).expect("log").len(), 5);
    assert!(log(&catalog, &vault, Path::new("notes/never.md")).expect("log").is_empty());
}

#[test]
fn a_fork_logs_each_side_that_changed_it_and_not_the_merge_taking_one() {
    let scratch = Scratch::new("fs-log-fork");
    let (mut catalog, vault, _) = soup(&scratch);
    let base: Vec<Link> = catalog.anchor_heads(&vault).expect("heads").into_iter().map(|(set, ..)| set).collect();
    let (ours, a) = put(&mut catalog, &scratch, &vault, "notes/a.md", "ours", Some(base.clone()));
    let (theirs, _) = put(&mut catalog, &scratch, &vault, "notes/b.md", "theirs", Some(base));
    assert_eq!(catalog.anchor_heads(&vault).expect("heads").len(), 2, "forked");
    let versions = log(&catalog, &vault, Path::new("notes/a.md")).expect("log");
    assert_eq!(versions.iter().map(|version| (&version.set, version.head)).collect::<Vec<_>>(), [(&versions.first().expect("first").set, false), (&ours, true)]);
    assert!(versions.iter().all(|version| version.set != theirs), "their side left it be");

    // Setting what the merge is, a.md as ours had it, changes nothing of it
    let merged = catalog.anchor_value(&vault).expect("value");
    let merge = catalog.set_anchor(&vault, merged.as_ref().expect("merged")).expect("set");
    let versions = log(&catalog, &vault, Path::new("notes/a.md")).expect("log");
    assert_eq!(changes(&versions).last(), Some(&(Change::Changed, Some(a))));
    assert!(versions.iter().all(|version| version.set != merge && !version.head));
}

#[test]
fn versions_are_numbered_and_counted_back_from_now() {
    let scratch = Scratch::new("fs-version-names");
    let (catalog, vault, _) = soup(&scratch);
    let cid = |name: &str| locate(&catalog, &Path::new("/vault").join(name)).expect("locate").at.expect("there");
    let (a, b, z) = (cid("notes/a.md"), cid("notes/b.md"), cid("School/z.txt"));
    let version = |at: u64, change: Change, was: Was| Version { set: vault.clone(), at, by: Vec::new(), change, was, head: false };
    let mut versions = vec![
        version(100, Change::Added, Was::There(a.clone(), Some(1))),
        version(100, Change::Changed, Was::There(b.clone(), Some(1))),
        version(200, Change::Removed, Was::Absent),
        version(300, Change::Unknown, Was::NotHere),
        version(400, Change::Added, Was::There(z.clone(), Some(1))),
    ];
    let named = |name: &str, versions: &[Version]| version_named(versions, name).map(|version| version.cid);
    let listed: Vec<(String, u64)> = numbered(&versions).into_iter().map(|version| (version.name, version.at)).collect();
    assert_eq!(listed, [("1".to_owned(), 100), ("2".to_owned(), 100), ("3".to_owned(), 400)], "only what had something there");
    assert_eq!(named("2", &versions), Some(b.clone()));
    assert_eq!(named("003", &versions), Some(z.clone()), "0s before it or not");
    for name in ["0", "4", "", "+1", " 1", "x"] {
        assert_eq!(named(name, &versions), None, "{name}");
    }

    // Back from what's there now, which isn't before itself
    assert_eq!(named("-1", &versions), Some(b.clone()));
    assert_eq!(named("-2", &versions), Some(a.clone()));
    for name in ["-3", "-0", "-", "--1", "-x"] {
        assert_eq!(named(name, &versions), None, "{name}");
    }
    // Gone, the last it was is the one before
    versions.push(version(500, Change::Removed, Was::Absent));
    assert_eq!(named("-1", &versions), Some(z));
    assert_eq!(named("-2", &versions), Some(b));

    // Padded to sort as text, once there are ten
    versions.extend((0..7).map(|at| version(600 + at, Change::Changed, Was::There(a.clone(), Some(1)))));
    let padded: Vec<String> = numbered(&versions).into_iter().map(|version| version.name).collect();
    assert_eq!((padded.first().map(String::as_str), padded.last().map(String::as_str), padded.len()), (Some("01"), Some("10"), 10));
    assert_eq!(named("1", &versions), Some(a));
}

/// What's said of a file, and its tags, are said of what's saved over it,
/// and a folder's of what it becomes; what it was keeps its notes, but
/// gives up its tags once nothing is it.
#[test]
fn what_s_said_of_a_file_is_said_of_what_s_saved_over_it() {
    use crate::claim::{Attr, Value, tag};
    let scratch = Scratch::new("fs-said");
    let (mut catalog, vault, files) = soup(&scratch);
    let at = |catalog: &Catalog, path: &str| find(catalog, Path::new(path)).expect("found").at.expect("there");
    let notes = |catalog: &Catalog, cid: &Link| -> Vec<String> {
        catalog.attrs_of(cid.multihash()).expect("attrs").remove(Attr::NOTE).unwrap_or_default().iter().map(|(_, attr)| attr.value().expect("a value").to_string()).collect()
    };
    let say = |catalog: &Catalog, cid: &Link, text: &str| catalog.set_attr(cid, Attr::NOTE, Some(Value::Text(text.to_owned()))).expect("said");
    let tags = |catalog: &Catalog, cid: &Link| -> Vec<String> {
        catalog.claims().expect("claims").tags(cid.multihash()).expect("tags").iter().filter_map(|tag| crate::claim::tag_name(tag).map(str::to_owned)).collect()
    };
    let save = |catalog: &mut Catalog, path: &str, data: &str| {
        write(&files.join(path), data);
        let value = add(catalog, &files);
        catalog.set_anchor(&vault, &value).expect("set");
    };

    let first = at(&catalog, "vault/notes/a.md");
    assert!(say(&catalog, &first, "the first letter").is_some());
    assert!(say(&catalog, &first, "the first letter").is_none(), "said already");
    say(&catalog, &at(&catalog, "vault/notes"), "letters");
    for name in ["family", "mime:text/plain"] {
        catalog.tag(&first, &tag(name).expect("tag")).expect("tagged");
    }
    catalog.set_attr(&first, "hk.mtime", Some(Value::Integer(5))).expect("said");

    save(&mut catalog, "notes/a.md", "a again");
    let second = at(&catalog, "vault/notes/a.md");
    assert_ne!(first, second);
    assert_eq!(notes(&catalog, &second), ["the first letter"]);
    assert_eq!(notes(&catalog, &at(&catalog, "vault/notes")), ["letters"], "the folder's too");
    assert!(!catalog.attrs_of(second.multihash()).expect("attrs").contains_key("hk.mtime"), "what's worked out isn't");
    assert_eq!(tags(&catalog, &second), ["family"]);
    assert_eq!(notes(&catalog, &first), ["the first letter"], "what it was has its note");
    assert!(tags(&catalog, &first).is_empty(), "but no tags, or it would be listed once for each save");

    // As it was again, what's said is what was said last, and it's tagged
    say(&catalog, &second, "alpha");
    save(&mut catalog, "notes/a.md", "a");
    assert_eq!(at(&catalog, "vault/notes/a.md"), first);
    assert_eq!(notes(&catalog, &first), ["alpha"]);
    assert!(tags(&catalog, &first).contains(&"family".to_owned()), "tagged again, once untagged");

    // Another file with a note of its own saved over it keeps its own
    let other = at(&catalog, "vault/notes/b.md");
    say(&catalog, &other, "the second");
    save(&mut catalog, "notes/a.md", "b");
    assert_eq!(at(&catalog, "vault/notes/a.md"), other);
    assert_eq!(notes(&catalog, &other), ["the second"]);

    // Still at `b.md`, so saving over one of them leaves it its tags
    catalog.tag(&other, &tag("kept").expect("tag")).expect("tagged");
    save(&mut catalog, "notes/a.md", "c");
    assert!(tags(&catalog, &other).contains(&"kept".to_owned()));
    let third = at(&catalog, "vault/notes/a.md");
    assert!(tags(&catalog, &third).contains(&"kept".to_owned()));

    // Taken away, it's not said of what comes after
    catalog.set_attr(&third, Attr::NOTE, None).expect("taken").expect("a claim");
    assert!(catalog.set_attr(&third, Attr::NOTE, None).expect("taken").is_none(), "nothing left to take");
    save(&mut catalog, "notes/a.md", "d");
    assert!(notes(&catalog, &at(&catalog, "vault/notes/a.md")).is_empty());

    // Made an anchor, a folder's note is the anchor's, and not its link's
    let folder = locate(&catalog, Path::new("vault/notes")).expect("found");
    let anchor = promote(&mut catalog, &folder).expect("promoted");
    assert_eq!(notes(&catalog, &anchor), ["letters"]);
    assert!(notes(&catalog, &at(&catalog, "vault/notes")).is_empty());
}

/// What's made from a file is of it as it was: once it's changed, that can
/// be told. It can be taken back, some or all, and said again; and it
/// keeps nothing, as it's only said.
#[test]
fn what_s_made_from_something_is_of_it_as_it_was() {
    use crate::claim::Claim;
    use crate::store::{RefIndex as _, names::Standing};
    let scratch = Scratch::new("fs-derive");
    let (mut catalog, vault, files) = soup(&scratch);
    let at = |catalog: &Catalog, path: &str| find(catalog, Path::new(path)).expect("found").at.expect("there");
    let (pdf, text, picture) = (at(&catalog, "vault/School/z.txt"), at(&catalog, "vault/notes/a.md"), at(&catalog, "vault/notes/b.md"));
    let from = |catalog: &Catalog, made: &Link| -> Vec<(usize, Option<String>)> {
        catalog.made_from(made.multihash()).expect("made").iter().map(|derive| (derive.from().len(), derive.by().map(str::to_owned))).collect()
    };
    let both = [text.clone(), picture.clone()];
    let said = catalog.say_made(&pdf, &both, Some("pandoc")).expect("said").expect("a claim");
    assert!(catalog.say_made(&pdf, &both, Some("pandoc")).expect("said").is_none(), "once");
    assert!(catalog.say_made(&pdf, std::slice::from_ref(&pdf), None).is_err() && catalog.say_made(&pdf, &[], None).is_err());
    assert_eq!(from(&catalog, &pdf), [(2, Some("pandoc".to_owned()))]);
    for source in &both {
        let into = catalog.made_into(source.multihash()).expect("into");
        assert_eq!(into.iter().map(crate::claim::Derive::target).collect::<Vec<_>>(), [std::slice::from_ref(&pdf)]);
        assert!(catalog.backrefs(source.multihash()).expect("backrefs").iter().all(|by| by.to_bytes() != said.multihash().to_bytes()), "not referred to, or it'd be kept");
    }

    // Said of one, it stands for the other; and all can be said again
    assert_eq!(catalog.unsay_made(&pdf, std::slice::from_ref(&picture)).expect("unsaid").len(), 1);
    assert_eq!(from(&catalog, &pdf), [(1, Some("pandoc".to_owned()))]);
    assert!(catalog.made_into(picture.multihash()).expect("into").is_empty());
    assert_eq!(catalog.unsay_made(&pdf, &[]).expect("unsaid").len(), 1);
    assert!(from(&catalog, &pdf).is_empty() && catalog.all_made().expect("all").is_empty());
    let again = catalog.say_made(&pdf, std::slice::from_ref(&text), Some("pandoc")).expect("said").expect("a claim");
    assert_eq!(catalog.all_made().expect("all").into_iter().map(|derive| Claim::Derive(derive).cid()).collect::<Vec<_>>(), [again]);

    // Heard again, as from another machine, one small enough to be its own
    // CID is the one here
    let small = Claim::Derive(crate::claim::Derive::new([picture], [text.clone()], None).expect("derive"));
    assert!(small.dissolves());
    let rows = |catalog: &Catalog| -> i64 { catalog.db().conn().query_row("SELECT count(*) FROM derive_claims", [], |row| row.get(0)).expect("count") };
    let before = rows(&catalog);
    for _ in 0..2 {
        catalog.put_claim(&small).expect("put");
    }
    assert_eq!(rows(&catalog), before + 1);

    // The Markdown's edited: the PDF's from what it was
    write(&files.join("notes/a.md"), "edited since");
    let value = add(&mut catalog, &files);
    catalog.set_anchor(&vault, &value).expect("set");
    let edited = at(&catalog, "vault/notes/a.md");
    assert!(catalog.made_into(edited.multihash()).expect("into").is_empty(), "not from what it is now");
    let standing = |cid: &Link| catalog.names_of([cid.multihash()]).expect("names").remove(0).into_values().collect::<Vec<_>>();
    assert_eq!((standing(&pdf), standing(&text)), (vec![Standing::Now], vec![Standing::Older]));
    assert_eq!(from(&catalog, &pdf).len(), 1);
}

/// Words are found in names, notes and tags, through mount points and in
/// what's mounted nowhere; a folder's name isn't every file's in it.
#[test]
fn words_are_found_in_names_notes_and_tags() {
    use crate::claim::{Attr, Value, tag};
    let scratch = Scratch::new("fs-find");
    let (mut catalog, vault, files) = soup(&scratch);
    let at = |catalog: &Catalog, path: &str| find(catalog, Path::new(path)).expect("found").at.expect("there");
    let found = |catalog: &Catalog, words: &[&str]| -> Vec<String> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        catalog.find_words(&words).expect("found").into_iter().map(|found| found.path.to_string_lossy().into_owned()).collect()
    };
    let say = |catalog: &Catalog, cid: &Link, text: &str| catalog.set_attr(cid, Attr::NOTE, Some(Value::Text(text.to_owned()))).expect("said");
    assert_eq!(found(&catalog, &["school"]), ["vault/School"], "not all that's in it");
    assert_eq!(found(&catalog, &["SCHOOL", "txt"]), ["vault/School/x/y.txt", "vault/School/z.txt"]);
    assert!(found(&catalog, &["school", "md"]).is_empty());
    assert!(found(&catalog, &[" "]).is_empty());

    let a = at(&catalog, "vault/notes/a.md");
    say(&catalog, &a, "from a Webtoon");
    catalog.tag(&at(&catalog, "vault/School/z.txt"), &tag("webtoon").expect("tag")).expect("tagged");
    assert_eq!(found(&catalog, &["webtoon"]), ["vault/notes/a.md", "vault/School/z.txt"], "what a note says first");
    assert_eq!(found(&catalog, &["webtoon", "notes"]), ["vault/notes/a.md"]);
    say(&catalog, &a, "from a comic");
    assert_eq!(found(&catalog, &["webtoon"]), ["vault/School/z.txt"], "what's said now, not what was");
    say(&catalog, &vault, "everything");
    assert_eq!(found(&catalog, &["everything"]), ["vault"], "of a mount point's anchor");

    // Mounted nowhere: an anchor, and what's kept loose; but not what
    // nothing keeps
    for (name, data) in [("lost/magic.txt", "letters"), ("loose/magic.svg", "lines"), ("dropped/magic.png", "dots")] {
        write(&scratch.path().join(name), data);
    }
    let (lost, loose) = (add(&mut catalog, &scratch.path().join("lost")), add(&mut catalog, &scratch.path().join("loose")));
    add(&mut catalog, &scratch.path().join("dropped"));
    let anchor = catalog.new_anchor().expect("anchor");
    catalog.set_anchor(&anchor, &lost).expect("set");
    catalog.keep(&loose).expect("keep");
    assert_eq!(found(&catalog, &["magic"]), [format!("anchors/{anchor}/magic.txt"), format!("cid/{loose}/magic.svg")]);
    say(&catalog, &anchor, "forgotten");
    assert_eq!(found(&catalog, &["forgotten"]), [format!("anchors/{anchor}")]);

    // In a file's text, after what's named or said so, the most so first;
    // of the files now in the soup only
    for (name, data) in [("text/one", "magic"), ("text/two", "magic, magic and magic"), ("gone/three", "magic")] {
        write(&scratch.path().join(name), data);
    }
    let (text, gone) = (add(&mut catalog, &scratch.path().join("text")), add(&mut catalog, &scratch.path().join("gone")));
    catalog.keep(&text).expect("keep");
    for dir in [&text, &gone] {
        catalog.batch(|catalog| crate::tags::reading::note_new(catalog, &crate::tags::sniff::fresh(catalog, None, dir))).expect("note");
    }
    crate::tags::reading::read_all(&mut catalog).expect("read");
    assert_eq!(
        found(&catalog, &["Magic"]),
        [format!("anchors/{anchor}/magic.txt"), format!("cid/{loose}/magic.svg"), format!("cid/{text}/two"), format!("cid/{text}/one")],
    );
    // What's gone from the soup isn't in it, though a version it was in is
    // kept, as `hk add` keeps what it adds
    let before = catalog.anchor_value(&vault).expect("value").expect("set");
    catalog.keep(&before).expect("keep");
    let z = at(&catalog, "vault/School/z.txt");
    std::fs::remove_file(files.join("School/z.txt")).expect("remove");
    let value = add(&mut catalog, &files);
    catalog.set_anchor(&vault, &value).expect("set");
    assert!(found(&catalog, &["webtoon"]).is_empty());
    // ...but what's taken out and kept itself is, by what it was called
    let gone = |catalog: &Catalog| catalog.find_words(&["z.txt".to_owned()]).expect("found").into_iter().map(|found| (found.path.to_string_lossy().into_owned(), found.was)).collect::<Vec<_>>();
    assert!(gone(&catalog).is_empty());
    catalog.keep(&z).expect("keep");
    assert_eq!(gone(&catalog), [(format!("cid/{z}"), Some(PathBuf::from("vault/School/z.txt")))]);
}

/// What's at a path through a view is read and written out without a
/// mount, whichever way the file's reached, and what's not there isn't.
#[test]
fn a_path_through_a_view_is_read_with_no_mount() {
    use std::os::unix::fs::PermissionsExt as _;
    use crate::view::{gzip::tests::gzip, tar::tests::tar, zip::tests::zip};
    let scratch = Scratch::new("fs-viewed");
    let (mut catalog, vault, files) = soup(&scratch);
    let tgz = gzip(&tar(&[("src/main.c", b'0', b"int main;", ""), ("src/link", b'2', b"", "main.c")]));
    let outer = zip(&[("2019/a.txt", b"a picture", 8, 0o100_600), ("src.tgz", &tgz, 0, 0o100_644), ("not.zip", b"words", 0, 0o100_644)]);
    for (name, data) in [("outer.zip", &outer), ("src.tgz", &tgz), ("log.gz", &gzip(b"a line"))] {
        fs::write(files.join(name), data).expect("write");
    }
    fs::create_dir(files.join("real.zip@zip")).expect("mkdir");
    write(&files.join("real.zip@zip/own.txt"), "its own");
    fs::write(files.join("real.zip"), &outer).expect("write");
    let value = add(&mut catalog, &files);
    catalog.set_anchor(&vault, &value).expect("set");
    link_view(&mut catalog, &Inside::Zip, Path::new("vault/outer.zip"), Path::new("vault/opened")).expect("link");
    link_view(&mut catalog, &Inside::Gzip, Path::new("vault/src.tgz"), Path::new("vault/src")).expect("link");

    let view = |path: &str| in_view(&catalog, Path::new(path));
    let cat = |path: &str| {
        let mut out = Vec::new();
        view(path).expect(path).expect("in a view").cat(&catalog, &mut out).map(|()| out)
    };
    let outer_cid = find(&catalog, Path::new("vault/outer.zip")).expect("outer").at.expect("there");
    for (path, data) in [
        ("vault/outer.zip@zip/2019/a.txt", "a picture"),
        ("vault/opened/2019/a.txt", "a picture"),
        ("vault/outer.zip@zip/src.tgz@tar/src/main.c", "int main;"),
        ("vault/opened/src.tgz@gzip@tar/src/main.c", "int main;"),
        ("vault/src.tgz@gzip@tar/src/main.c", "int main;"),
        ("vault/src@tar/src/main.c", "int main;"),
        ("vault/log.gz@gzip", "a line"),
        (&format!("cid/{outer_cid}@zip/2019/a.txt"), "a picture"),
    ] {
        assert_eq!(cat(path).expect(path), data.as_bytes(), "{path}");
        // What it's said to be at leads to it too
        let said = view(path).expect(path).expect("in a view").path();
        assert_eq!(cat(&said).expect("said"), data.as_bytes(), "{said}");
    }
    assert_eq!(view("vault/opened").expect("opened").expect("a view").names(&catalog).expect("names"), [b"2019".to_vec(), b"not.zip".to_vec(), b"src.tgz".to_vec()]);
    assert!(cat("vault/opened/2019").is_err(), "a directory");
    for ordinary in ["vault/outer.zip", "vault/School", "vault/nothing", "vault/nothing@zip/a", "vault/outer.zip@rar/a", "vault/real.zip@zip/own.txt", "vault/real.zip@zip/2019"] {
        assert!(view(ordinary).expect(ordinary).is_none(), "{ordinary}");
    }
    for wrong in ["vault/outer.zip@zip/nothing", "vault/outer.zip@zip/not.zip@zip", "vault/outer.zip@zip/2019/a.txt/b", "vault/log.gz@zip", "vault/log.gz@gzip/x", "vault/School@zip"] {
        assert!(view(wrong).is_err(), "{wrong}");
    }

    let dest = scratch.path().join("out");
    view("vault/opened").expect("opened").expect("a view").get(&catalog, &dest).expect("get");
    assert_eq!(fs::read(dest.join("2019/a.txt")).expect("a"), b"a picture");
    assert_eq!(fs::read(dest.join("src.tgz")).expect("tgz"), tgz);
    assert_eq!(fs::metadata(dest.join("2019/a.txt")).expect("a").permissions().mode() & 0o777, 0o600);
    assert!(view("vault/opened").expect("opened").expect("a view").get(&catalog, &dest).is_err(), "there already");
    view("vault/src.tgz@tar/src").expect("src").expect("a view").get(&catalog, &scratch.path().join("src")).expect("get");
    assert_eq!(fs::read_link(scratch.path().join("src/link")).expect("link"), Path::new("main.c"));
    let modified = fs::metadata(scratch.path().join("src/main.c")).expect("main").modified().expect("mtime");
    assert_eq!(modified.duration_since(std::time::UNIX_EPOCH).expect("since").as_secs(), 1_600_000_000);
}

/// A program in the soup's `views/` is a view by its name, and one linked
/// by `hk view` is by its CID, so it's kept with the link and stays what it
/// was.
#[test]
fn a_program_in_views_is_a_view_by_its_name() {
    use crate::store::RefIndex as _;
    use crate::view::{tar::tests::tar, wasm::tests::{BZ2, bzip2}};
    let scratch = Scratch::new("fs-views");
    let (mut catalog, vault, files) = soup(&scratch);
    fs::write(files.join("log.bz2"), bzip2(b"a line")).expect("write");
    fs::write(files.join("src.tar.bz2"), bzip2(&tar(&[("src/main.c", b'0', b"int main;", "")]))).expect("write");
    let value = add(&mut catalog, &files);
    catalog.set_anchor(&vault, &value).expect("set");
    let cat = |catalog: &Catalog, path: &str| {
        let mut out = Vec::new();
        in_view(catalog, Path::new(path)).expect(path).map(|view| view.cat(catalog, &mut out).map(|()| String::from_utf8(out).expect("text")).expect("cat"))
    };
    assert_eq!(cat(&catalog, "vault/log.bz2@bz2"), None, "no such view yet");
    assert_eq!(views(&catalog).len(), 3);

    let top = scratch.path().join("top");
    fs::create_dir(top.join(VIEWS)).expect("mkdir");
    fs::write(top.join(VIEWS).join("bz2.wasm"), BZ2).expect("write");
    fs::write(top.join(VIEWS).join("broken.wasm"), "words").expect("write");
    fs::write(top.join(VIEWS).join("zip.wasm"), BZ2).expect("write");
    let root = catalog.root_anchor().expect("root").expect("a root");
    let with = add(&mut catalog, &top);
    catalog.set_anchor(&root, &with).expect("set");
    assert_eq!(views(&catalog).into_iter().map(|(name, _)| name).collect::<Vec<_>>(), ["zip", "tar", "gzip", "bz2"]);
    assert_eq!(cat(&catalog, "vault/log.bz2@bz2").as_deref(), Some("a line"));
    assert_eq!(cat(&catalog, "vault/src.tar.bz2@bz2@tar/src/main.c").as_deref(), Some("int main;"));
    assert_eq!(cat(&catalog, "vault/src.tar.bz2@tar/src/main.c").as_deref(), Some("int main;"), "gone through by itself");
    assert!(in_view(&catalog, Path::new("vault/log.bz2@tar")).is_err(), "no tar in it");
    assert!(in_view(&catalog, Path::new("vault/log.bz2@broken")).is_err());
    assert_eq!(cat(&catalog, "vault/log.bz2@gmail.com"), None);

    let program = find(&catalog, Path::new("views/bz2.wasm")).expect("views").at.expect("there");
    assert_eq!(cat(&catalog, &format!("vault/log.bz2@{program}")).as_deref(), Some("a line"), "by its CID");
    let inside = view_named(&catalog, b"bz2").expect("named").expect("a view");
    let of = link_view(&mut catalog, &inside, Path::new("vault/log.bz2"), Path::new("vault/log")).expect("link");
    let link = find(&catalog, Path::new("vault/log")).expect("link").at.expect("there");
    let block = catalog.get_block(&link).expect("get").expect("there");
    assert_eq!(crate::links::links(link.codec(), block.data()).expect("links"), [of, program.clone()]);
    assert!(catalog.backrefs(program.multihash()).expect("backrefs").iter().any(|from| from.to_bytes() == link.multihash().to_bytes()), "indexed too");

    // A tar packed so names the program it's gone through, and then itself
    let of = link_view(&mut catalog, &Inside::Tar, Path::new("vault/src.tar.bz2"), Path::new("vault/src")).expect("link");
    let link = find(&catalog, Path::new("vault/src")).expect("link").at.expect("there");
    let block = catalog.get_block(&link).expect("get").expect("there");
    assert_eq!(crate::links::links(link.codec(), block.data()).expect("links"), [of.clone(), program.clone()]);
    let main = in_view(&catalog, Path::new("vault/src/src/main.c")).expect("main").expect("a view");
    assert_eq!(main.path(), format!("cid/{of}@{program}@tar/src/main.c"));

    fs::remove_dir_all(top.join(VIEWS)).expect("remove");
    let without = add(&mut catalog, &top);
    catalog.set_anchor(&root, &without).expect("set");
    assert_eq!(cat(&catalog, "vault/log.bz2@bz2"), None);
    assert_eq!(cat(&catalog, "vault/log").as_deref(), Some("a line"));
    assert_eq!(cat(&catalog, "vault/src/src/main.c").as_deref(), Some("int main;"));
}
