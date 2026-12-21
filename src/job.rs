//! Jobs: a WASM program run over what it's handed, and what it made.
//!
//! A job is a block, `{wasi: <program>, args: [...], in: {<name>: <cid>}}`:
//! the program, built for WASI (`wasm32-wasip1`), what it's asked, and
//! what it's given to read in `/in`, each by its name. What it may do is
//! only that (see `wasi`), so what it makes is all of what it's given, and
//! the same each time: a job is run once, and once it's said what it made,
//! that's had, never run again.
//!
//! What it made is a block too, `{job, out, stdout, stderr, exit | trap}`,
//! said to be made from the job (a `derive`, by `job`), which is how it's
//! found again. `out` is what it left in `/out`, a directory.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::Path;

use crate::block::Block;
use crate::cid::{AnyCid, CidRef as _, Cidv1Spec, CidVersion, DAG_CBOR_CODEC};
use crate::dagcbor;
use crate::export;
use crate::import::Importer;
use crate::model::{Ipld, Link};
use crate::multihash::MultihashFunc;
use crate::store::{Catalog, Error, Result};

mod interpreted;
pub mod wasi;

/// What says a job made something.
pub const BY: &str = "job";

/// The longest program a job may run.
pub const PROGRAM_MOST: usize = 64 << 20;

/// What a job's program is called, as it's run.
const NAME: &[u8] = b"job";

/// A program, what it's asked, and what it's given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub program: Link,
    pub args: Vec<String>,
    /// What it reads in `/in`, by name.
    pub inputs: BTreeMap<String, Link>,
}

/// How a job's program ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It ended itself, saying how it went: 0 for well.
    Exit(u32),
    /// It went wrong, as the engine says.
    Trap(String),
}

/// What a job made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub job: Link,
    /// What it left in `/out`.
    pub out: Link,
    pub stdout: Link,
    pub stderr: Link,
    pub ended: Ended,
}

fn block_of(ipld: &Ipld) -> Block {
    Block::hash(Cidv1Spec::new(DAG_CBOR_CODEC, MultihashFunc::Sha2_256), dagcbor::to_vec(ipld).unwrap_or_default().into())
}

fn cid_of(block: &Block) -> Link { AnyCid::V1(block.cid().clone()) }

impl Job {
    fn ipld(&self) -> Ipld {
        Ipld::Map(BTreeMap::from([
            ("wasi".to_owned(), Ipld::Link(self.program.clone())),
            ("args".to_owned(), Ipld::List(self.args.iter().cloned().map(Ipld::String).collect())),
            ("in".to_owned(), Ipld::Map(self.inputs.iter().map(|(name, cid)| (name.clone(), Ipld::Link(cid.clone()))).collect())),
        ]))
    }

    pub fn block(&self) -> Block { block_of(&self.ipld()) }

    pub fn cid(&self) -> Link { cid_of(&self.block()) }

    /// What's given it as random, from the job itself.
    fn seed(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.cid().to_bytes().hash(&mut hasher);
        hasher.finish()
    }
}

impl Ran {
    fn ipld(&self) -> Ipld {
        let mut map = BTreeMap::from([
            ("job".to_owned(), Ipld::Link(self.job.clone())),
            ("out".to_owned(), Ipld::Link(self.out.clone())),
            ("stdout".to_owned(), Ipld::Link(self.stdout.clone())),
            ("stderr".to_owned(), Ipld::Link(self.stderr.clone())),
        ]);
        match &self.ended {
            Ended::Exit(code) => map.insert("exit".to_owned(), Ipld::Integer((*code).into())),
            Ended::Trap(why) => map.insert("trap".to_owned(), Ipld::String(why.clone())),
        };
        Ipld::Map(map)
    }

    fn from_ipld(ipld: &Ipld) -> Option<Self> {
        let Ipld::Map(map) = ipld else {
            return None;
        };
        let link = |name: &str| match map.get(name) {
            Some(Ipld::Link(link)) => Some(link.clone()),
            _ => None,
        };
        let ended = match (map.get("exit"), map.get("trap")) {
            (Some(Ipld::Integer(code)), None) => Ended::Exit(u32::try_from(*code).ok()?),
            (None, Some(Ipld::String(why))) => Ended::Trap(why.clone()),
            _ => return None,
        };
        Some(Self { job: link("job")?, out: link("out")?, stdout: link("stdout")?, stderr: link("stderr")?, ended })
    }

    pub fn block(&self) -> Block { block_of(&self.ipld()) }
}

/// What's been said a job made, if it's been run.
pub fn had(catalog: &Catalog, job: &Link) -> Result<Option<Ran>> {
    for made in catalog.made_into(job.multihash())? {
        if made.by() != Some(BY) || made.from() != std::slice::from_ref(job) {
            continue;
        }
        for target in made.target() {
            let Ok(bytes) = export::read_at(catalog, target, 0, 1 << 20) else {
                continue;
            };
            if let Some(ran) = dagcbor::from_slice::<Ipld>(&bytes).ok().as_ref().and_then(Ran::from_ipld).filter(|ran| ran.job == *job) {
                return Ok(Some(ran));
            }
        }
    }
    Ok(None)
}

/// Run a job in this repo, unless it's been run, and say what it made:
/// whether it's what was had. What it says is shown as it's said, if
/// `echo`, as well as kept.
pub fn run(repo: &Path, job: &Job, echo: bool) -> Result<(Ran, bool)> {
    let mut catalog = Catalog::open_repo(repo)?;
    let block = job.block();
    catalog.put_block(&block, CidVersion::V1)?;
    let cid = cid_of(&block);
    if let Some(ran) = had(&catalog, &cid)? {
        return Ok((ran, true));
    }
    let program = export::read_at(&catalog, &job.program, 0, PROGRAM_MOST.saturating_add(1))?;
    if program.len() > PROGRAM_MOST {
        return Err(Error::User(format!("{} is longer than a job's program may be, {} MiB", job.program, PROGRAM_MOST >> 20)));
    }
    let out = tempfile::Builder::new().prefix("job-").tempdir_in(repo)?;
    let mut args = vec![NAME.to_vec()];
    args.extend(job.args.iter().map(|arg| arg.as_bytes().to_vec()));
    let inputs = job.inputs.iter().map(|(name, cid)| (name.as_bytes().to_vec(), cid.clone())).collect();
    let wasi = wasi::Wasi::new(Catalog::open_repo(repo)?, args, inputs, out.path().to_path_buf(), echo, job.seed());
    let (wasi, ended) = interpreted::run(&program, wasi).map_err(|why| Error::User(format!("{} can't be run: {why}", job.program)))?;
    let (_, stdout, stderr) = wasi.said();
    let importer = Importer { hidden: true, ..Importer::default() };
    let made = importer.add_path(out.path(), &mut catalog, &mut |_, _| {})?.ok_or_else(|| Error::User("what the job made was nothing".into()))?;
    let ran = Ran {
        job: cid.clone(),
        out: AnyCid::V1(made.cid),
        stdout: AnyCid::V1(importer.add_file(stdout.as_slice(), &mut catalog)?.cid),
        stderr: AnyCid::V1(importer.add_file(stderr.as_slice(), &mut catalog)?.cid),
        ended,
    };
    let block = ran.block();
    catalog.put_block(&block, CidVersion::V1)?;
    catalog.say_made(&cid_of(&block), &[cid], Some(BY))?;
    Ok((ran, false))
}

#[cfg(test)]
mod tests;
