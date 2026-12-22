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

fn add(catalog: &mut Catalog, path: &Path) -> Link {
    let importer = Importer { hidden: true, ..Importer::default() };
    AnyCid::V1(importer.add_path(path, catalog, &mut |_, _| {}).expect("import").expect("root").cid)
}

fn text(catalog: &Catalog, cid: &Link) -> String {
    String::from_utf8(export::read_at(catalog, cid, 0, 1 << 20).expect("read")).expect("text")
}

/// What's at a path in a directory.
fn at(catalog: &Catalog, dir: &Link, path: &str) -> Link {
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

#[test]
fn a_job_reads_only_what_it_s_given_and_what_it_leaves_in_out_is_what_it_made() {
    let scratch = Scratch::new("job-walk");
    let dir = kept(&scratch);
    for (by, repo) in [(By::Interpreted, "interpreted"), (By::Compiled(Some(&dir)), "compiled")] {
        let (repo, job) = walking(&scratch, repo, &["hello", "there"]);
        let (ran, had_it) = run_by(&repo, &job, false, by).expect("run");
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
    let (ran, _) = run_by(&repo, &job, false, By::Interpreted).expect("run");
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    assert_eq!(had(&catalog, &job.cid()).expect("had"), Some(ran.clone()));
    assert_eq!(run_by(&repo, &job, false, By::Interpreted).expect("again"), (ran.clone(), true));

    // Another repo, compiled afresh, makes the same, and keeps what it's compiled to
    let (elsewhere, same) = walking(&scratch, "elsewhere", &[]);
    assert_eq!(same, job);
    let (there, had_it): (Ran, bool) = run_by(&elsewhere, &job, false, By::Compiled(Some(&dir))).expect("run");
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
        assert_eq!(run_by(&repo, &job, false, by).expect("run").0.ended, Ended::Exit(3), "{by:?}");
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
    let (ran, had_it) = run_by(&repo, &job, false, By::Interpreted).expect("run");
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
    use super::standing::{Failed, Given, Standing, add as stand, pass, remove};
    let scratch = Scratch::new("job-standing");
    let (repo, job) = walking(&scratch, "repo", &[]);
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let (notes, made) = (catalog.new_anchor().expect("anchor"), catalog.new_anchor().expect("anchor"));
    let inputs = BTreeMap::from([("all".to_owned(), Given::Cid(notes.clone())), ("sub".to_owned(), Given::At { anchor: notes.clone(), path: "sub".to_owned() })]);
    let standing = Standing { program: Given::Cid(job.program.clone()), args: Vec::new(), inputs, out: Some(made.clone()) };
    let cid = stand(&repo, &standing).expect("add");
    let mut failed = Failed::new();
    let counts = |catalog: &Catalog| text(catalog, &at(catalog, &catalog.anchor_value(&made).expect("value").expect("made"), "counts"));

    // What it reads is nothing yet, so nor is it
    assert_eq!(pass(&repo, &catalog, &mut failed).expect("pass"), 0);
    assert_eq!(catalog.anchor_value(&made).expect("value"), None);
    catalog.set_anchor(&notes, job.inputs.get("dir").expect("dir")).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut failed).expect("pass"), 1);
    assert_eq!(counts(&catalog), "all/a.txt 2\nall/sub/b.txt 3\nsub/b.txt 3\n");
    assert_eq!(pass(&repo, &catalog, &mut failed).expect("pass"), 0, "had, not run again");

    // What it reads changed, it's run again
    let more = scratch.path().join("more");
    fs::create_dir_all(more.join("sub")).expect("mkdir");
    fs::write(more.join("sub/c.txt"), "c\n").expect("write");
    let more = add(&mut catalog, &more);
    catalog.set_anchor(&notes, &more).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut failed).expect("pass"), 1);
    assert_eq!(counts(&catalog), "all/sub/c.txt 1\nsub/c.txt 1\n");

    // What it makes can't go where it reads, or it would run for ever
    assert!(stand(&repo, &Standing { out: Some(notes.clone()), ..standing }).is_err());

    // Stopped, it's run no more
    assert!(remove(&repo, &cid).expect("remove"));
    catalog.set_anchor(&notes, job.inputs.get("one").expect("one")).expect("set");
    assert_eq!(pass(&repo, &catalog, &mut failed).expect("pass"), 0);
    assert_eq!(counts(&catalog), "all/sub/c.txt 1\nsub/c.txt 1\n");
}
