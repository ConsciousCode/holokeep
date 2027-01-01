//! Standing jobs: jobs run again whenever what they read changes.
//!
//! A standing job's program and inputs may be anchors, or paths in them,
//! rather than fixed CIDs, and it may name an anchor to put what it makes
//! in. Whenever what they are now makes a job that hasn't been run, it's
//! run, and the anchor's set to what it made.
//!
//! As a term is to a value: a standing job is open, an anchor standing for
//! whatever it is now; what it is now is a [`Job`], fixed, which is run
//! once; and what that made, a [`Ran`], is the value.
//!
//! Two more things set one off. One given `every` a while is given the
//! time too, as `/in/time`: when the while it's in began, in seconds since
//! 1970, so it's a new job each while. And one given `each` of a folder is
//! run on each file in it, one at a time, as `/in/<name>` and with its path
//! in the folder as its last argument; what it makes goes to a folder like
//! it, each file's in a directory by the file's name. Each file's job is
//! had once run, so it's the files that arrive or change that run.
//!
//! Standing jobs are files in the soup's `jobs/`, beside the programs
//! there: `jobs/<name>.job`, each the standing job in dag-json. So every
//! machine of the account knows them, and each runs those it's the one
//! to: of the machines the file's pinned on, if any, else of those holding
//! it, the one online ranking first by rendezvous on the job's name. Every
//! machine that knows the same works out the same one, and the job goes
//! where a pin puts it, near what it reads. What it reads that isn't there
//! is fetched as it's read.
//!
//! Nothing's remembered from one look to the next: each works out what's
//! so and makes it so, so a change from anywhere (the mount, `hk anchor
//! set`, another machine) is had at the next.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::{Ended, Job, Ran, block_of, cid_of, had, run};
use crate::block::Block;
use crate::cid::{CidRef as _, CidVersion, Cidv1Spec, RAW_CODEC};
use crate::claim::is_anchor;
use crate::dagjson;
use crate::export;
use crate::keys::peer_id;
use crate::model::{Ipld, Link};
use crate::multihash::MultihashFunc;
use crate::store::{BlockIndex as _, Catalog, Error, Result};

mod each;

/// What a standing job's file is called after its name, in `jobs/`.
pub const SUFFIX: &str = ".job";

/// The most a standing job's file is read of.
const FILE_MOST: usize = 1 << 20;

/// The peers this node's connected to, by peer ID, as it says them.
pub type Online = Arc<Mutex<HashSet<String>>>;

/// How often what standing jobs are now is looked at.
const EVERY: Duration = Duration::from_secs(2);

/// What a program or input stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// A CID, as it is; or an anchor, as it is now.
    Cid(Link),
    /// What's at a path in an anchor, as it is now.
    At { anchor: Link, path: String },
    /// When the while it's in now began, every so many seconds since 1970,
    /// as text.
    Every(u64),
}

/// What `every` gives a job, as `/in/time`.
pub const TIME: &str = "time";

impl Given {
    fn ipld(&self) -> Ipld {
        match self {
            Self::Cid(cid) => Ipld::Link(cid.clone()),
            Self::At { anchor, path } => Ipld::Map(BTreeMap::from([("anchor".to_owned(), Ipld::Link(anchor.clone())), ("path".to_owned(), Ipld::String(path.clone()))])),
            Self::Every(seconds) => Ipld::Map(BTreeMap::from([("every".to_owned(), Ipld::Integer((*seconds).into()))])),
        }
    }

    fn from_ipld(ipld: &Ipld) -> Option<Self> {
        match ipld {
            Ipld::Link(cid) => Some(Self::Cid(cid.clone())),
            Ipld::Map(map) => match (map.get("anchor"), map.get("path"), map.get("every")) {
                (Some(Ipld::Link(anchor)), Some(Ipld::String(path)), None) => Some(Self::At { anchor: anchor.clone(), path: path.clone() }),
                (None, None, Some(Ipld::Integer(seconds))) => u64::try_from(*seconds).ok().filter(|&seconds| seconds > 0).map(Self::Every),
                _ => None,
            },
            _ => None,
        }
    }

    /// What it is now: none if an anchor's nothing yet, or nothing's at the
    /// path. Mount points on the way are followed.
    pub fn now(&self, catalog: &Catalog) -> Result<Option<Link>> {
        let (anchor, path) = match self {
            Self::Cid(cid) if !is_anchor(cid) => return Ok(Some(cid.clone())),
            Self::Cid(anchor) => (anchor, ""),
            Self::At { anchor, path } => (anchor, path.as_str()),
            &Self::Every(seconds) => return Ok(Some(Self::time(catalog, seconds)?)),
        };
        let Some(mut at) = catalog.anchor_value(anchor)? else {
            return Ok(None);
        };
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let Ok(entries) = export::list(catalog, &at) else {
                return Ok(None);
            };
            let Some(entry) = entries.into_iter().find(|entry| entry.name == name.as_bytes()) else {
                return Ok(None);
            };
            // A mount point is what its anchor is now, as the mount shows it
            at = match crate::fs::mount_point(catalog, &entry.cid)? {
                Some(mounted) => match catalog.anchor_value(&mounted)? {
                    Some(value) => value,
                    None => return Ok(None),
                },
                None => entry.cid,
            };
        }
        Ok(Some(at))
    }

    /// When the while it's in now began, every `seconds`, put as a block.
    fn time(catalog: &Catalog, seconds: u64) -> Result<Link> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let began = now.checked_div(seconds).unwrap_or_default().saturating_mul(seconds);
        let block = Block::hash(Cidv1Spec::new(RAW_CODEC, MultihashFunc::Sha2_256), began.to_string().into_bytes().into());
        catalog.put_block(&block, CidVersion::V1)?;
        Ok(cid_of(&block))
    }

    /// The anchor it reads, if it reads one.
    fn anchor(&self) -> Option<&Link> {
        match self {
            Self::Cid(cid) => Some(cid).filter(|cid| is_anchor(cid)),
            Self::At { anchor, .. } => Some(anchor),
            Self::Every(_) => None,
        }
    }
}

/// A job whose program and inputs may be anchors, and where what it makes goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub program: Given,
    pub args: Vec<String>,
    pub inputs: BTreeMap<String, Given>,
    /// A folder whose every file it's run on, by the name it's given it as.
    pub each: Option<(String, Given)>,
    /// The anchor set to what it makes, once it's run well.
    pub out: Option<Link>,
}

impl Standing {
    fn ipld(&self) -> Ipld {
        let mut map = BTreeMap::from([
            ("wasi".to_owned(), self.program.ipld()),
            ("args".to_owned(), Ipld::List(self.args.iter().cloned().map(Ipld::String).collect())),
            ("in".to_owned(), Ipld::Map(self.inputs.iter().map(|(name, given)| (name.clone(), given.ipld())).collect())),
        ]);
        if let Some((name, folder)) = &self.each {
            map.insert("each".to_owned(), Ipld::Map(BTreeMap::from([(name.clone(), folder.ipld())])));
        }
        if let Some(out) = &self.out {
            map.insert("out".to_owned(), Ipld::Link(out.clone()));
        }
        Ipld::Map(map)
    }

    fn from_ipld(ipld: &Ipld) -> Option<Self> {
        let Ipld::Map(map) = ipld else {
            return None;
        };
        let args = match map.get("args")? {
            Ipld::List(args) => args.iter().map(|arg| match arg {
                Ipld::String(arg) => Some(arg.clone()),
                _ => None,
            }).collect::<Option<_>>()?,
            _ => return None,
        };
        let inputs = match map.get("in")? {
            Ipld::Map(inputs) => inputs.iter().map(|(name, given)| Some((name.clone(), Given::from_ipld(given)?))).collect::<Option<_>>()?,
            _ => return None,
        };
        let out = match map.get("out") {
            Some(Ipld::Link(out)) => Some(out.clone()),
            None => None,
            Some(_) => return None,
        };
        let each = match map.get("each") {
            Some(Ipld::Map(each)) if each.len() == 1 => {
                let (name, folder) = each.iter().next()?;
                Some((name.clone(), Given::from_ipld(folder)?))
            },
            None => None,
            Some(_) => return None,
        };
        Some(Self { program: Given::from_ipld(map.get("wasi")?)?, args, inputs, each, out })
    }

    pub fn cid(&self) -> Link { cid_of(&block_of(&self.ipld())) }

    /// What it is now, a job, if all it stands for is something: run on
    /// each file of a folder, the job each is but for the file.
    pub fn now(&self, catalog: &Catalog) -> Result<Option<Job>> {
        let Some(program) = self.program.now(catalog)? else {
            return Ok(None);
        };
        let mut inputs = BTreeMap::new();
        for (name, given) in &self.inputs {
            let Some(cid) = given.now(catalog)? else {
                return Ok(None);
            };
            inputs.insert(name.clone(), cid);
        }
        Ok(Some(Job { program, args: self.args.clone(), inputs }))
    }

    /// It as its file holds it, in dag-json.
    pub fn text(&self) -> Result<Vec<u8>> {
        dagjson::to_vec(&self.ipld()).map_err(|e| Error::User(format!("a standing job can't be written: {e}")))
    }

    /// The standing job a file holds.
    pub fn read(catalog: &Catalog, file: &Link) -> Result<Self> {
        let bytes = export::read_at(catalog, file, 0, FILE_MOST)?;
        dagjson::from_slice::<Ipld>(&bytes).ok().as_ref().and_then(Self::from_ipld).ok_or_else(|| Error::User(format!("{file} is no standing job")))
    }

    /// Whether it can stand: given nothing twice, and making what it
    /// doesn't read, or it would run for ever.
    pub fn check(&self) -> Result<()> {
        let each = self.each.as_ref();
        if let Some(name) = each.map(|(name, _)| name).filter(|name| self.inputs.contains_key(*name)) {
            return Err(Error::User(format!("{name} is given twice")));
        }
        if let Some(out) = &self.out {
            let read = self.inputs.values().chain(each.map(|(_, folder)| folder)).chain([&self.program]).any(|given| given.anchor() == Some(out));
            if read || !is_anchor(out) {
                return Err(Error::User(format!("{out}: what a standing job makes goes to an anchor it doesn't read, or it would run for ever")));
            }
        }
        Ok(())
    }
}

/// The standing jobs in the soup's `jobs/`: each one's name and file.
pub fn listed(catalog: &Catalog) -> Result<Vec<(String, Link)>> {
    let Some(root) = catalog.root_anchor()? else {
        return Ok(Vec::new());
    };
    let Some(jobs) = (Given::At { anchor: root, path: crate::fs::JOBS.to_owned() }).now(catalog)? else {
        return Ok(Vec::new());
    };
    let Ok(entries) = export::list(catalog, &jobs) else {
        return Ok(Vec::new());
    };
    Ok(entries.into_iter().filter_map(|entry| Some((String::from_utf8(entry.name).ok()?.strip_suffix(SUFFIX).filter(|name| !name.is_empty())?.to_owned(), entry.cid))).collect())
}

/// The machine that runs a standing job, by its key, of this one and
/// those online; none if none it may be run by is up.
///
/// Of the machines its file's pinned on, if any, else of those holding it,
/// it's the one ranking first for its name. This machine goes by its
/// node's key, as others know it by, or by any of [`Catalog::mine`] where
/// a pin names it.
pub fn runner<S: std::hash::BuildHasher>(catalog: &Catalog, name: &str, file: &Link, online: &HashSet<String, S>) -> Result<Option<Link>> {
    Ok(first(name, may_run(catalog, file, online)?))
}

/// The machines up that may run a standing job, of which [`runner`] picks
/// one: those its file's pinned on, else those holding it.
pub fn may_run<S: std::hash::BuildHasher>(catalog: &Catalog, file: &Link, online: &HashSet<String, S>) -> Result<Vec<Link>> {
    let mine = catalog.mine();
    let pinned = catalog.pinned_devices(file.multihash())?;
    let may = if pinned.is_empty() {
        let sighted = catalog.sighted(file.multihash())?;
        // Any key that's been a device of the user's: a machine a device was
        // split from is one no longer, but holds and runs things still, and
        // a revoked one is let in by no member to be online
        let mut holders: Vec<Link> = catalog.devices()?.into_iter().map(|(key, _)| key).filter(|key| sighted.contains(&peer_id(key))).collect();
        holders.extend(mine.first().cloned().filter(|_| catalog.has(file.multihash()).unwrap_or(false)));
        holders
    } else {
        pinned
    };
    let mut may: Vec<Link> = may.into_iter().filter(|key| mine.contains(key) || online.contains(&peer_id(key))).collect();
    may.sort_by_key(Link::to_bytes);
    may.dedup();
    Ok(may)
}

/// Of machines, by their device keys, the one ranking first for a name:
/// the same of the same, whatever order they're in, and each first for
/// its share of names.
pub fn first(name: &str, machines: impl IntoIterator<Item = Link>) -> Option<Link> {
    use sha2::Digest as _;
    let rank = |key: &Link| sha2::Sha256::new().chain_update(b"holokeep standing job\0").chain_update(name.as_bytes()).chain_update(b"\0").chain_update(key.to_bytes()).finalize();
    machines.into_iter().max_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.to_bytes().cmp(&b.to_bytes())))
}

/// What's last gone wrong of each standing job: the job it was, if it got
/// that far. So it's said once, not at every look.
pub type Failed = HashMap<Vec<u8>, Option<Link>>;

/// What's remembered from one look to the next, to save work alone: what
/// went wrong, what's been made of folders, and which machine each job's
/// run by, to say when that changes.
#[derive(Debug, Default)]
pub struct Looks {
    pub failed: Failed,
    made: each::Made,
    runners: HashMap<String, Vec<Link>>,
}

/// Where standing jobs are run: the repo, its catalog, and the node what
/// isn't here is fetched through, if any.
#[derive(Clone, Copy)]
pub struct Here<'a> {
    pub repo: &'a Path,
    pub catalog: &'a Catalog,
    pub through: Option<&'a super::Through>,
}

/// Look once at what each standing job this machine runs is now, running
/// what hasn't been run and setting where it goes: how many jobs were run.
pub fn pass<S: std::hash::BuildHasher>(here: Here<'_>, looks: &mut Looks, online: &HashSet<String, S>) -> Result<usize> {
    let mut ran = 0usize;
    let mine = here.catalog.mine();
    let listed = listed(here.catalog)?;
    looks.runners.retain(|name, _| listed.iter().any(|(listed, _)| listed == name));
    for (name, file) in listed {
        let may = may_run(here.catalog, &file, online)?;
        let runner = first(&name, may.iter().cloned());
        if looks.runners.get(&name) != Some(&may) {
            let by = match &runner {
                Some(key) if mine.contains(key) => "here".to_owned(),
                Some(key) => format!("by {}", peer_id(key)),
                None => "nowhere, as no machine it may be run by is online".to_owned(),
            };
            let of: Vec<String> = may.iter().map(peer_id).collect();
            eprintln!("standing job {name} is run {by}, of {}", if of.is_empty() { "none".to_owned() } else { of.join(", ") });
            looks.runners.insert(name.clone(), may);
        }
        if !runner.is_some_and(|runner| mine.contains(&runner)) {
            continue;
        }
        match once(here, &name, &file, &mut looks.made) {
            Ok(done) => {
                ran = ran.saturating_add(done);
                looks.failed.remove(&file.to_bytes());
            },
            Err((job, e)) => {
                if looks.failed.get(&file.to_bytes()) != Some(&job) {
                    eprintln!("standing job {name}: {e}");
                }
                looks.failed.insert(file.to_bytes(), job);
            },
        }
    }
    Ok(ran)
}

/// What a standing job is now, run if it hasn't been, and where it goes
/// set: how many jobs were run; or, if it went wrong, the job it was, if it
/// got that far.
fn once(here: Here<'_>, name: &str, file: &Link, made: &mut each::Made) -> std::result::Result<usize, (Option<Link>, Error)> {
    let catalog = here.catalog;
    let standing = Standing::read(catalog, file).and_then(|standing| standing.check().map(|()| standing)).map_err(|e| (None, e))?;
    let Some(job) = standing.now(catalog).map_err(|e| (None, e))? else {
        return Ok(0);
    };
    if let Some((given, folder)) = &standing.each {
        let Some(folder) = folder.now(catalog).map_err(|e| (None, e))? else {
            return Ok(0);
        };
        let (mirror, ran) = each::Each::new(here, name, &job, given, made).folder(&folder).map_err(|e| (Some(folder.clone()), e))?;
        if let Some(out) = &standing.out {
            put(catalog, name, out, &mirror).map_err(|e| (Some(folder), e))?;
        }
        return Ok(ran);
    }
    let id = job.cid();
    let (ran, done) = ran(here, name, &job).map_err(|e| (Some(id.clone()), e))?;
    if let (Some(out), Ended::Exit(0)) = (&standing.out, &ran.ended) {
        put(catalog, name, out, &ran.out).map_err(|e| (Some(id), e))?;
    }
    Ok(usize::from(done))
}

/// What a job made: had, or run now, saying so; and whether it was run.
fn ran(here: Here<'_>, name: &str, job: &Job) -> Result<(Ran, bool)> {
    let id = job.cid();
    if let Some(ran) = had(here.catalog, &id)? {
        return Ok((ran, false));
    }
    let (ran, _) = run(here.repo, job, false, here.through)?;
    eprintln!("standing job {name} ran {id}, which made {}", ran.out);
    if let Ended::Exit(code) = ran.ended && code != 0 {
        eprintln!("standing job {name}: {id} ended with {code}");
    }
    Ok((ran, true))
}

/// Set an anchor to what a standing job made, if it isn't that.
fn put(catalog: &Catalog, name: &str, out: &Link, made: &Link) -> Result<()> {
    if catalog.anchor_value(out)?.as_ref() != Some(made) {
        catalog.set_anchor(out, made)?;
        eprintln!("standing job {name}: {out} is {made} now");
    }
    Ok(())
}

/// Look at what standing jobs are, now and then, on a thread of its own,
/// until `stop`: run by this machine, by its node's key, among those
/// `online`, fetching what isn't here `through` its node.
pub fn watch(repo: PathBuf, stop: Arc<AtomicBool>, online: Online, through: Option<super::Through>, machine: Option<Link>) {
    std::thread::Builder::new()
        .name("standing jobs".into())
        .spawn(move || {
            let mut looks = Looks::default();
            let mut unopened = None;
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                // Opened afresh each look, as a command is: one kept open
                // knows the account as it was, before a first invite gave it
                // a key and a user of its own, say
                // Not caught up with its volumes: the node does that
                match Catalog::open_repo_as_is(&repo) {
                    Ok(mut catalog) => {
                        unopened = None;
                        if let Some(through) = &through {
                            catalog.fetch_through(Arc::clone(&through.fetch));
                        }
                        if let Some(machine) = &machine {
                            catalog.set_machine(machine.clone());
                        }
                        let online = online.lock().unwrap_or_else(PoisonError::into_inner).clone();
                        if let Err(e) = pass(Here { repo: &repo, catalog: &catalog, through: through.as_ref() }, &mut looks, &online) {
                            eprintln!("standing jobs weren't all looked at: {e}");
                        }
                    },
                    // Said once, till it's something else
                    Err(e) => {
                        let e = e.to_string();
                        if unopened.as_ref() != Some(&e) {
                            eprintln!("standing jobs aren't looked at for now: {e}");
                        }
                        unopened = Some(e);
                    },
                }
                while !stop.load(Ordering::Relaxed) && started.elapsed() < EVERY {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        })
        .map_err(|e| eprintln!("standing jobs aren't looked at: {e}"))
        .ok();
}
