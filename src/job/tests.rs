use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::{By, Ended, Job, Ran, had, run_by};
use crate::cid::{AnyCid, CidVersion};
use crate::claim::{Claim, Derive, Sign};
use crate::keys::Key;
use crate::export;
use crate::import::Importer;
use crate::model::Link;
use crate::store::Catalog;
use crate::testutil::Scratch;

/// A job that walks `/in`, counting lines into `/out/counts` and copying
/// each file upper-cased into `/out/upper/` (`tests/jobs/walk`).
const WALK: &[u8] = include_bytes!("../../tests/jobs/walk.wasm");

pub(super) fn add(catalog: &mut Catalog, path: &Path) -> Link {
    let importer = Importer { hidden: true, ..Importer::default() };
    AnyCid::V1(importer.add_path(path, catalog, &mut |_, _| {}).expect("import").expect("root").cid)
}

pub(super) fn text(catalog: &Catalog, cid: &Link) -> String {
    String::from_utf8(export::read_at(catalog, cid, 0, 1 << 20).expect("read")).expect("text")
}

/// What's at a path in a directory.
pub(super) fn at(catalog: &Catalog, dir: &Link, path: &str) -> Link {
    path.split('/').fold(dir.clone(), |dir, name| {
        export::list(catalog, &dir).expect("list").into_iter().find(|entry| entry.name == name.as_bytes()).unwrap_or_else(|| panic!("no {path}")).cid
    })
}

/// A repo holding `walk`, a directory and a file: the job over them.
fn walking(scratch: &Scratch, repo: &str, args: &[&str]) -> (std::path::PathBuf, Job) {
    let given = scratch.path().join("given");
    fs::create_dir_all(given.join("sub")).expect("mkdir");
    fs::write(given.join("a.txt"), "one\ntwo\n").expect("write");
    fs::write(given.join("sub/b.txt"), "x\ny\nz\n").expect("write");
    fs::write(scratch.path().join("one"), "alone\n").expect("write");
    let repo = scratch.path().join(repo);
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let block = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), WALK.into());
    catalog.put_block(&block, CidVersion::V1).expect("put");
    let inputs = BTreeMap::from([("dir".to_owned(), add(&mut catalog, &given)), ("one".to_owned(), add(&mut catalog, &scratch.path().join("one")))]);
    (repo, Job { program: AnyCid::V1(block.cid().clone()), args: args.iter().map(|&arg| arg.to_owned()).collect(), inputs })
}

fn kept(scratch: &Scratch) -> std::path::PathBuf { scratch.path().join("kept") }

/// Stand a job in the soup, as `jobs/<name>.job`, made of what's in
/// `jobs`; or, with none, take it away. `jobs/` is a mount point at the
/// root anchor's top, as a folder made there through the mount is. Its file.
pub(super) fn stand(catalog: &mut Catalog, jobs: &Path, name: &str, standing: Option<&super::standing::Standing>) -> Option<Link> {
    let file = jobs.join(format!("{name}{}", super::standing::SUFFIX));
    fs::create_dir_all(jobs).expect("mkdir");
    match standing {
        Some(standing) => fs::write(&file, standing.text().expect("text")).expect("write"),
        None => fs::remove_file(&file).expect("remove"),
    }
    let value = add(catalog, jobs);
    let anchor = catalog.new_anchor().expect("anchor");
    catalog.set_anchor(&anchor, &value).expect("set");
    let top = jobs.with_extension("top");
    fs::create_dir_all(&top).expect("mkdir");
    let link = top.join(crate::fs::JOBS);
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(format!("/anchors/{anchor}"), &link).expect("symlink");
    let root = catalog.root_anchor().expect("root").expect("a root");
    let top = add(catalog, &top);
    catalog.set_anchor(&root, &top).expect("set");
    standing.map(|_| at(catalog, &value, &format!("{name}{}", super::standing::SUFFIX)))
}

/// A look at the standing jobs this machine runs, alone.
pub(super) fn pass(repo: &Path, catalog: &Catalog, looks: &mut super::standing::Looks) -> usize {
    super::standing::pass(super::standing::Here { repo, catalog, through: None }, looks, &std::collections::HashSet::new()).expect("pass")
}

#[test]
fn a_job_reads_only_what_it_s_given_and_what_it_leaves_in_out_is_what_it_made() {
    let scratch = Scratch::new("job-walk");
    let dir = kept(&scratch);
    for (by, repo) in [(By::Interpreted, "interpreted"), (By::Compiled(Some(&dir)), "compiled")] {
        let (repo, job) = walking(&scratch, repo, &["hello", "there"]);
        let (ran, had_it) = run_by(&repo, &job, false, by, None).expect("run");
        assert!(!had_it);
        let catalog = Catalog::open_repo(&repo).expect("catalog");
        let said = text(&catalog, &ran.stdout);
        assert_eq!(ran.ended, Ended::Exit(0), "{by:?}: {said}{}", text(&catalog, &ran.stderr));
        assert!(said.contains("asked: hello there\n"), "{said}");
        assert!(said.contains("time: 0\n"), "no clock: {said}");
        assert!(said.contains("inputs read only: true\n"), "{by:?}: {said}");
        assert_eq!(text(&catalog, &ran.stderr), "wrote 3 files, counts 34 bytes\n");
        assert_eq!(text(&catalog, &at(&catalog, &ran.out, "counts")), "dir/a.txt 2\ndir/sub/b.txt 3\none 1\n");
        assert_eq!(text(&catalog, &at(&catalog, &ran.out, "upper/dir/sub/b.txt")), "X\nY\nZ\n");
        assert_eq!(text(&catalog, &at(&catalog, &ran.out, "upper/one")), "ALONE\n");
    }
}

#[test]
fn a_job_run_again_is_had_not_run_and_is_the_same_wherever_and_however_it_s_run() {
    let scratch = Scratch::new("job-again");
    let dir = kept(&scratch);
    let (repo, job) = walking(&scratch, "repo", &[]);
    let (ran, _) = run_by(&repo, &job, false, By::Interpreted, None).expect("run");
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    assert_eq!(had(&catalog, &job.cid()).expect("had"), Some(ran.clone()));
    assert_eq!(run_by(&repo, &job, false, By::Interpreted, None).expect("again"), (ran.clone(), true));

    // Another repo, compiled afresh, makes the same, and keeps what it's compiled to
    let (elsewhere, same) = walking(&scratch, "elsewhere", &[]);
    assert_eq!(same, job);
    let (there, had_it): (Ran, bool) = run_by(&elsewhere, &job, false, By::Compiled(Some(&dir)), None).expect("run");
    assert!(!had_it);
    assert_eq!(there, ran);
    if cfg!(feature = "compile") {
        let compiled: Vec<_> = fs::read_dir(&dir).expect("kept").collect();
        assert_eq!(compiled.len(), 1, "what it's compiled to is kept");
    }
}

#[test]
fn a_job_ends_as_its_program_says() {
    let scratch = Scratch::new("job-fail");
    let dir = kept(&scratch);
    for (by, repo) in [(By::Interpreted, "interpreted"), (By::Compiled(Some(&dir)), "compiled")] {
        let (repo, job) = walking(&scratch, repo, &["fail"]);
        assert_eq!(run_by(&repo, &job, false, by, None).expect("run").0.ended, Ended::Exit(3), "{by:?}");
    }
}

/// A stranger saying a job made something: a forged result, which must
/// not be had for what the job made. Its user's other devices are believed.
fn forged(catalog: &Catalog, job: &Job, by: &crate::keys::Key) -> Ran {
    catalog.put_block(&job.block(), CidVersion::V1).expect("put");
    let ran = Ran { job: job.cid(), out: job.program.clone(), stdout: job.program.clone(), stderr: job.program.clone(), ended: Ended::Exit(0) };
    let block = ran.block();
    catalog.put_block(&block, CidVersion::V1).expect("put");
    let derive = Claim::Derive(Derive::new([AnyCid::V1(block.cid().clone())], [job.cid()], Some(super::BY.to_owned())).expect("derive"));
    catalog.put_block(&derive.block(), CidVersion::V1).expect("put");
    let sign = Claim::Sign(Sign::new(by, [derive.cid()], None, 1).expect("sign"));
    catalog.put_block(&sign.block(), CidVersion::V1).expect("put");
    ran
}

#[test]
fn a_job_is_had_only_as_its_user_says_it_ran() {
    let scratch = Scratch::new("job-forged");
    let (repo, job) = walking(&scratch, "repo", &[]);
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    let lie = forged(&catalog, &job, &Key::generate().expect("key"));
    assert_eq!(had(&catalog, &job.cid()).expect("had"), None, "a stranger's word");
    drop(catalog);
    let (ran, had_it) = run_by(&repo, &job, false, By::Interpreted, None).expect("run");
    assert!(!had_it, "run, not had");
    assert_ne!(ran, lie);
    assert_eq!(had(&Catalog::open_repo(&repo).expect("catalog"), &job.cid()).expect("had"), Some(ran), "its own word");

    // In a user's mesh, what another of their devices says
    let (theirs, job) = walking(&scratch, "theirs", &["other"]);
    let catalog = Catalog::open_repo(&theirs).expect("catalog");
    let root = catalog.found_user(b"pass", crate::keys::Cost::NONE).expect("found").0;
    let device = Key::generate().expect("key");
    catalog.certify(&root, &device.id()).expect("certify");
    let said = forged(&catalog, &job, &device);
    assert_eq!(had(&catalog, &job.cid()).expect("had"), Some(said));
}

#[test]
fn a_standing_job_runs_as_what_it_reads_changes_and_puts_what_it_made_where_it_says() {
    use super::standing::{Given, Looks, Standing};
    let scratch = Scratch::new("job-standing");
    let top = scratch.path().join("top");
    let (repo, job) = walking(&scratch, "repo", &[]);
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let (notes, made) = (catalog.new_anchor().expect("anchor"), catalog.new_anchor().expect("anchor"));
    let inputs = BTreeMap::from([("all".to_owned(), Given::Cid(notes.clone())), ("sub".to_owned(), Given::At { anchor: notes.clone(), path: "sub".to_owned() })]);
    let standing = Standing { program: Given::Cid(job.program.clone()), args: Vec::new(), inputs, each: None, out: Some(made.clone()) };
    stand(&mut catalog, &top, "walk", Some(&standing));
    let mut failed = Looks::default();
    let counts = |catalog: &Catalog| text(catalog, &at(catalog, &catalog.anchor_value(&made).expect("value").expect("made"), "counts"));

    // What it reads is nothing yet, so nor is it
    assert_eq!(pass(&repo, &catalog, &mut failed), 0);
    assert_eq!(catalog.anchor_value(&made).expect("value"), None);
    catalog.set_anchor(&notes, job.inputs.get("dir").expect("dir")).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut failed), 1);
    assert_eq!(counts(&catalog), "all/a.txt 2\nall/sub/b.txt 3\nsub/b.txt 3\n");
    assert_eq!(pass(&repo, &catalog, &mut failed), 0, "had, not run again");

    // What it reads changed, it's run again
    let more = scratch.path().join("more");
    fs::create_dir_all(more.join("sub")).expect("mkdir");
    fs::write(more.join("sub/c.txt"), "c\n").expect("write");
    let more = add(&mut catalog, &more);
    catalog.set_anchor(&notes, &more).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut failed), 1);
    assert_eq!(counts(&catalog), "all/sub/c.txt 1\nsub/c.txt 1\n");

    // What it makes can't go where it reads, or it would run for ever
    assert!(Standing { out: Some(notes.clone()), ..standing }.check().is_err());

    // Taken away, it's run no more
    stand(&mut catalog, &top, "walk", None);
    catalog.set_anchor(&notes, job.inputs.get("one").expect("one")).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut failed), 0);
    assert_eq!(counts(&catalog), "all/sub/c.txt 1\nsub/c.txt 1\n");
}

#[test]
fn a_standing_job_on_each_file_runs_on_those_that_arrive_and_puts_what_each_made_by_its_path() {
    use super::standing::{Given, Looks, Standing};
    let scratch = Scratch::new("job-each");
    let top = scratch.path().join("top");
    let (repo, job) = walking(&scratch, "repo", &[]);
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let (folder, made) = (catalog.new_anchor().expect("anchor"), catalog.new_anchor().expect("anchor"));
    let standing = Standing { program: Given::Cid(job.program.clone()), args: Vec::new(), inputs: BTreeMap::new(), each: Some(("file".to_owned(), Given::Cid(folder.clone()))), out: Some(made.clone()) };
    stand(&mut catalog, &top, "each", Some(&standing));
    assert!(Standing { inputs: BTreeMap::from([("file".to_owned(), Given::Cid(folder.clone()))]), ..standing.clone() }.check().is_err(), "given twice");
    assert!(Standing { out: Some(folder.clone()), ..standing }.check().is_err(), "made where it reads");
    let mut looks = Looks::default();
    let counts = |catalog: &Catalog, path: &str| text(catalog, &at(catalog, &catalog.anchor_value(&made).expect("value").expect("made"), &format!("{path}/counts")));

    // Each file's run on, by its path; one whose job fails is left out
    let given = scratch.path().join("each");
    fs::create_dir_all(given.join("sub")).expect("mkdir");
    fs::write(given.join("a.txt"), "one\ntwo\n").expect("write");
    fs::write(given.join("sub/b.txt"), "x\ny\nz\n").expect("write");
    fs::write(given.join("fail"), "no\n").expect("write");
    let first = add(&mut catalog, &given);
    catalog.set_anchor(&folder, &first).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut looks), 3);
    assert_eq!(counts(&catalog, "a.txt"), "file 2\n");
    assert_eq!(counts(&catalog, "sub/b.txt"), "file 3\n");
    let top: Vec<_> = export::list(&catalog, &catalog.anchor_value(&made).expect("value").expect("made")).expect("list").into_iter().map(|entry| entry.name).collect();
    assert_eq!(top, [b"a.txt".to_vec(), b"sub".to_vec()], "what failed is left out");
    let b = at(&catalog, &first, "sub/b.txt");
    assert!(had(&catalog, &Job { program: job.program, args: vec!["sub/b.txt".to_owned()], inputs: BTreeMap::from([("file".to_owned(), b)]) }.cid()).expect("had").is_some(), "asked with its path");
    assert_eq!(pass(&repo, &catalog, &mut looks), 0, "had, not run again");

    // A file arrives: it alone is run
    fs::write(given.join("sub/c.txt"), "c\n").expect("write");
    let second = add(&mut catalog, &given);
    catalog.set_anchor(&folder, &second).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut Looks::default()), 1, "only what's new, though nothing's remembered");
    assert_eq!(counts(&catalog, "sub/c.txt"), "file 1\n");
    assert_eq!(counts(&catalog, "a.txt"), "file 2\n");
}

#[test]
fn a_standing_job_every_while_is_given_when_the_while_began_and_run_again_in_the_next() {
    use super::standing::{Given, Looks, Standing, TIME};
    let scratch = Scratch::new("job-every");
    let (repo, job) = walking(&scratch, "repo", &[]);
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let made = catalog.new_anchor().expect("anchor");
    let since = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("since").as_secs();
    let daily = Standing { program: Given::Cid(job.program), args: Vec::new(), inputs: BTreeMap::from([(TIME.to_owned(), Given::Every(86_400))]), each: None, out: None };
    let (before, now, after) = (since(), daily.now(&catalog).expect("now").expect("job"), since());
    let began: u64 = text(&catalog, now.inputs.get(TIME).expect("time")).parse().expect("seconds");
    assert!(began.is_multiple_of(86_400) && began <= after && before.saturating_sub(began) < 86_400, "{began}");

    let secondly = Standing { inputs: BTreeMap::from([(TIME.to_owned(), Given::Every(1))]), out: Some(made.clone()), ..daily };
    stand(&mut catalog, &scratch.path().join("top"), "secondly", Some(&secondly));
    let mut looks = Looks::default();
    assert_eq!(pass(&repo, &catalog, &mut looks), 1);
    let first = catalog.anchor_value(&made).expect("value");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(pass(&repo, &catalog, &mut looks), 1, "a new while");
    assert_eq!(text(&catalog, &at(&catalog, &catalog.anchor_value(&made).expect("value").expect("made"), "counts")), "time 1\n");
    assert!(first.is_some());
}

#[test]
fn a_standing_job_is_run_by_the_machine_it_s_pinned_on_that_s_online_else_by_one_holding_it() {
    use super::standing::{Given, Looks, Standing, first, runner};
    use std::collections::HashSet;
    let scratch = Scratch::new("job-runner");
    let (repo, job) = walking(&scratch, "repo", &[]);
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let top = scratch.path().join("top");
    let made = catalog.new_anchor().expect("anchor");
    let standing = Standing { program: Given::Cid(job.program.clone()), args: Vec::new(), inputs: job.inputs.iter().map(|(name, cid)| (name.clone(), Given::Cid(cid.clone()))).collect(), each: None, out: Some(made.clone()) };
    let file = stand(&mut catalog, &top, "walk", Some(&standing)).expect("file");
    let me = catalog.signer().expect("signer").id();
    let other = Key::generate().expect("key").id();
    let (none, up) = (HashSet::new(), HashSet::from([crate::keys::peer_id(&other)]));

    // Pinned nowhere, it's run by whichever machine holding it ranks
    // first: here, holding it alone, for none else is said to
    assert_eq!(runner(&catalog, "walk", &file, &none).expect("runner"), Some(me.clone()));

    // Pinned on another, it's run there, once that's online, and not here
    catalog.keep_on(&file, None, std::slice::from_ref(&other)).expect("pin");
    assert_eq!(runner(&catalog, "walk", &file, &none).expect("runner"), None, "none it's pinned on is online");
    assert_eq!(runner(&catalog, "walk", &file, &up).expect("runner"), Some(other.clone()));
    let mut looks = Looks::default();
    assert_eq!(super::standing::pass(super::standing::Here { repo: &repo, catalog: &catalog, through: None }, &mut looks, &up).expect("pass"), 0);
    assert_eq!(catalog.anchor_value(&made).expect("value"), None, "not run here");

    // Pinned here too, it's whichever of the two ranks first for its name
    catalog.keep_on(&file, None, std::slice::from_ref(&me)).expect("pin");
    let ranked = first("walk", [me.clone(), other.clone()]);
    assert_eq!(ranked, first("walk", [other.clone(), me.clone()]), "whatever the order");
    assert_eq!(runner(&catalog, "walk", &file, &up).expect("runner"), ranked);
    assert_eq!(runner(&catalog, "walk", &file, &none).expect("runner"), Some(me.clone()), "the other's away");
    assert_eq!(pass(&repo, &catalog, &mut looks), 1);
    assert!(catalog.anchor_value(&made).expect("value").is_some());

    // Names spread over machines
    let names: Vec<String> = (0..64).map(|n| format!("job{n}")).collect();
    let mine = names.iter().filter(|name| first(name, [me.clone(), other.clone()]) == Some(me.clone())).count();
    assert!((16..=48).contains(&mine), "{mine} of 64");
}

#[test]
fn a_job_given_what_isn_t_here_and_can_t_be_fetched_makes_nothing_kept_till_it_can_be_read() {
    let scratch = Scratch::new("job-unread");
    let (repo, mut job) = walking(&scratch, "repo", &[]);
    let away = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), b"held elsewhere\n".to_vec().into());
    job.inputs.insert("one".to_owned(), AnyCid::V1(away.cid().clone()));
    let e = run_by(&repo, &job, false, By::Interpreted, None).expect_err("not kept");
    assert!(e.to_string().contains("couldn't read what it was given"), "{e}");
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    assert!(had(&catalog, &super::cid_of(&job.block())).expect("had").is_none(), "a failure of this machine's isn't the job's answer");
    catalog.put_block(&away, CidVersion::V1).expect("put");
    drop(catalog);
    let (ran, had_it) = run_by(&repo, &job, false, By::Interpreted, None).expect("ran");
    assert!(!had_it);
    assert_eq!(ran.ended, Ended::Exit(0));
}

/// The job putting what the IMDb datasets say of each film beside its note (`jobs/imdb`).
const IMDB: &[u8] = include_bytes!("../../jobs/imdb.wasm");

#[test]
fn each_note_naming_a_film_is_copied_with_what_imdb_says_of_it_and_the_rest_as_they_are() {
    use std::io::Write as _;
    let scratch = Scratch::new("job-imdb");
    let imdb = scratch.path().join("imdb");
    fs::create_dir_all(&imdb).expect("mkdir");
    let mut basics = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    basics.write_all(b"tconst\ttitleType\tprimaryTitle\toriginalTitle\tisAdult\tstartYear\tendYear\truntimeMinutes\tgenres\n\
tt0115491\tvideo\tAladdin and the King of Thieves\tAladdin and the King of Thieves\t0\t1996\t\\N\t81\tAdventure,Animation\n\
tt5640450\tmovie\tARQ\tARQ\t0\t2016\t\\N\t88\tAction,Sci-Fi\n\
tt0000009\tmovie\tSomething Else\tSomething Else\t0\t1894\t\\N\t45\tRomance\n").expect("gz");
    fs::write(imdb.join("title.basics.tsv.gz"), basics.finish().expect("gz")).expect("write");
    for (table, rows) in [
        ("title.ratings", "tconst\taverageRating\tnumVotes\ntt5640450\t6.4\t52000\n"),
        ("title.crew", "tconst\tdirectors\twriters\ntt5640450\tnm1\tnm1,nm4\ntt0115491\t\\N\t\\N\n"),
        ("title.principals", "tconst\tordering\tnconst\tcategory\tjob\tcharacters\ntt5640450\t2\tnm3\tactress\t\\N\t[\"Hannah\"]\ntt5640450\t1\tnm2\tactor\t\\N\t[\"Renton\"]\ntt5640450\t3\tnm5\tcomposer\t\\N\t\\N\n"),
        ("name.basics", "nconst\tprimaryName\tbirthYear\nnm1\tTony Elliott\t\\N\nnm2\tRobbie Amell\t1988\nnm3\tRachael Taylor\t1984\nnm4\tSomeone Else\t\\N\n"),
    ] {
        fs::write(imdb.join(format!("{table}.tsv")), rows).expect("write");
    }
    let notes = scratch.path().join("notes");
    fs::create_dir_all(notes.join("seen")).expect("mkdir");
    fs::write(notes.join("ARQ.md"), "---\nimdb: 5640450\ncreated at: 2025-02-26\n---\n").expect("write");
    fs::write(notes.join("seen/Aladdin and the King of Thieves.md"), "---\nimdb: tt0115491\n---\nThe best of the three.\n").expect("write");
    fs::write(notes.join("Lost.md"), "imdb: 99999999\n").expect("write");
    fs::write(notes.join("Wishlist.md"), "Films to see.\n").expect("write");
    let repo = scratch.path().join("repo");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let program = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), IMDB.into());
    catalog.put_block(&program, CidVersion::V1).expect("put");
    let job = Job { program: AnyCid::V1(program.cid().clone()), args: Vec::new(), inputs: BTreeMap::from([("imdb".to_owned(), add(&mut catalog, &imdb)), ("notes".to_owned(), add(&mut catalog, &notes))]) };
    drop(catalog);
    let (ran, _) = run_by(&repo, &job, false, By::Compiled(Some(&kept(&scratch))), None).expect("ran");
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    assert_eq!(ran.ended, Ended::Exit(0), "{}", text(&catalog, &ran.stderr));
    assert_eq!(text(&catalog, &ran.stdout), "4 notes, 2 of them films IMDb has\n");
    assert_eq!(text(&catalog, &ran.stderr), "Lost.md: IMDb has no tt99999999\n");
    assert_eq!(text(&catalog, &at(&catalog, &ran.out, "ARQ.md")), "---\ntitle: \"ARQ\"\nyear: 2016\nkind: \"movie\"\nruntime: \"88 minutes\"\ngenres: [\"Action\",\"Sci-Fi\"]\n\
directed by: [\"Tony Elliott\"]\nwritten by: [\"Someone Else\"]\nstarring: [\"Robbie Amell (Renton)\",\"Rachael Taylor (Hannah)\"]\nrating: \"6.4 of 10, from 52000 votes\"\nimdb: \"tt5640450\"\n---\n");
    assert_eq!(text(&catalog, &at(&catalog, &ran.out, "seen/Aladdin and the King of Thieves.md")), "---\ntitle: \"Aladdin and the King of Thieves\"\nyear: 1996\nkind: \"video\"\nruntime: \"81 minutes\"\ngenres: [\"Adventure\",\"Animation\"]\nimdb: \"tt0115491\"\n---\n\nThe best of the three.\n");
    assert_eq!(text(&catalog, &at(&catalog, &ran.out, "Lost.md")), "imdb: 99999999\n");
    assert_eq!(text(&catalog, &at(&catalog, &ran.out, "Wishlist.md")), "Films to see.\n");
}
