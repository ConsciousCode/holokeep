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
//! A machine's are in `<repo>/standing/`, a file each, named by the standing
//! job's CID, so only the machines it's added on run it, and no two race to
//! set what it makes. Nothing's remembered from one look to the next: each
//! works out what's so and makes it so, so a change from anywhere (the
//! mount, `hk anchor set`, another machine) is had at the next.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{Ended, Job, Ran, block_of, cid_of, had, run};
use crate::cid::{CidRef as _, CidVersion};
use crate::claim::is_anchor;
use crate::dagcbor;
use crate::export;
use crate::model::{Ipld, Link};
use crate::store::{Catalog, Error, Result};

/// Where a machine's standing jobs are, in its repo.
pub const DIR: &str = "standing";

/// How often what standing jobs are now is looked at.
const EVERY: Duration = Duration::from_secs(2);

/// What a program or input stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// A CID, as it is; or an anchor, as it is now.
    Cid(Link),
    /// What's at a path in an anchor, as it is now.
    At { anchor: Link, path: String },
}

impl Given {
    fn ipld(&self) -> Ipld {
        match self {
            Self::Cid(cid) => Ipld::Link(cid.clone()),
            Self::At { anchor, path } => Ipld::Map(BTreeMap::from([("anchor".to_owned(), Ipld::Link(anchor.clone())), ("path".to_owned(), Ipld::String(path.clone()))])),
        }
    }

    fn from_ipld(ipld: &Ipld) -> Option<Self> {
        match ipld {
            Ipld::Link(cid) => Some(Self::Cid(cid.clone())),
            Ipld::Map(map) => match (map.get("anchor"), map.get("path")) {
                (Some(Ipld::Link(anchor)), Some(Ipld::String(path))) => Some(Self::At { anchor: anchor.clone(), path: path.clone() }),
                _ => None,
            },
            _ => None,
        }
    }

    /// What it is now: none if an anchor's nothing yet, or nothing's at the path.
    pub fn now(&self, catalog: &Catalog) -> Result<Option<Link>> {
        let (anchor, path) = match self {
            Self::Cid(cid) if !is_anchor(cid) => return Ok(Some(cid.clone())),
            Self::Cid(anchor) => (anchor, ""),
            Self::At { anchor, path } => (anchor, path.as_str()),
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
            at = entry.cid;
        }
        Ok(Some(at))
    }
}

/// A job whose program and inputs may be anchors, and where what it makes goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub program: Given,
    pub args: Vec<String>,
    pub inputs: BTreeMap<String, Given>,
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
        Some(Self { program: Given::from_ipld(map.get("wasi")?)?, args, inputs, out })
    }

    pub fn cid(&self) -> Link { cid_of(&block_of(&self.ipld())) }

    /// What it is now, a job, if all it stands for is something.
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

    /// The standing job a CID names, in a catalog.
    pub fn read(catalog: &Catalog, cid: &Link) -> Result<Self> {
        let bytes = export::read_at(catalog, cid, 0, 1 << 20)?;
        dagcbor::from_slice::<Ipld>(&bytes).ok().as_ref().and_then(Self::from_ipld).ok_or_else(|| Error::User(format!("{cid} is no standing job")))
    }
}

/// Add a standing job to this machine's: its CID. Its block's kept, so
/// what it names that's fixed is too.
pub fn add(repo: &Path, standing: &Standing) -> Result<Link> {
    if let Some(out) = &standing.out {
        let read = standing.inputs.values().chain([&standing.program]).any(|given| match given {
            Given::Cid(cid) | Given::At { anchor: cid, .. } => cid == out,
        });
        if read || !is_anchor(out) {
            return Err(Error::User(format!("{out}: what a standing job makes goes to an anchor it doesn't read, or it would run for ever")));
        }
    }
    let catalog = Catalog::open_repo(repo)?;
    let block = block_of(&standing.ipld());
    catalog.put_block(&block, CidVersion::V1)?;
    let cid = cid_of(&block);
    catalog.keep(&cid)?;
    let dir = repo.join(DIR);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(cid.to_string()), b"")?;
    Ok(cid)
}

/// This machine's standing jobs.
pub fn listed(repo: &Path) -> Result<Vec<Link>> {
    let Ok(entries) = fs::read_dir(repo.join(DIR)) else {
        return Ok(Vec::new());
    };
    let mut listed: Vec<Link> = entries.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok()).collect();
    listed.sort_by_key(ToString::to_string);
    Ok(listed)
}

/// Stop a standing job on this machine, and let its block go: whether it was one.
pub fn remove(repo: &Path, cid: &Link) -> Result<bool> {
    let file = repo.join(DIR).join(cid.to_string());
    if !file.exists() {
        return Ok(false);
    }
    fs::remove_file(file)?;
    Catalog::open_repo(repo)?.unkeep(cid)?;
    Ok(true)
}

/// What's last gone wrong of each standing job: the job it was, if it got
/// that far. So it's said once, not at every look.
pub type Failed = HashMap<Vec<u8>, Option<Link>>;

/// Look once at what each standing job is now, running what hasn't been
/// run and setting where it goes: how many were run.
pub fn pass(repo: &Path, catalog: &Catalog, failed: &mut Failed) -> Result<usize> {
    let mut ran = 0usize;
    for cid in listed(repo)? {
        match once(repo, catalog, &cid) {
            Ok(done) => {
                ran = ran.saturating_add(usize::from(done));
                failed.remove(&cid.to_bytes());
            },
            Err((job, e)) => {
                if failed.get(&cid.to_bytes()) != Some(&job) {
                    eprintln!("standing job {cid}: {e}");
                }
                failed.insert(cid.to_bytes(), job);
            },
        }
    }
    Ok(ran)
}

/// What a standing job is now, run if it hasn't been, and where it goes
/// set: whether it was run; or, if it went wrong, the job it was, if it
/// got that far.
fn once(repo: &Path, catalog: &Catalog, cid: &Link) -> std::result::Result<bool, (Option<Link>, Error)> {
    let standing = Standing::read(catalog, cid).map_err(|e| (None, e))?;
    let Some(job) = standing.now(catalog).map_err(|e| (None, e))? else {
        return Ok(false);
    };
    let id = job.cid();
    let (ran, done): (Ran, bool) = if let Some(ran) = had(catalog, &id).map_err(|e| (Some(id.clone()), e))? {
        (ran, false)
    } else {
        let (ran, _) = run(repo, &job, false).map_err(|e| (Some(id.clone()), e))?;
        eprintln!("standing job {cid} ran {id}, which made {}", ran.out);
        (ran, true)
    };
    if let (Some(out), Ended::Exit(0)) = (&standing.out, &ran.ended)
        && catalog.anchor_value(out).map_err(|e| (Some(id.clone()), e))?.as_ref() != Some(&ran.out)
    {
        catalog.set_anchor(out, &ran.out).map_err(|e| (Some(id.clone()), e))?;
        eprintln!("standing job {cid}: {out} is {} now", ran.out);
    }
    if done && let Ended::Exit(code) = ran.ended && code != 0 {
        eprintln!("standing job {cid}: {id} ended with {code}");
    }
    Ok(done)
}

/// Look at what standing jobs are, now and then, on a thread of its own,
/// until `stop`.
pub fn watch(repo: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("standing jobs".into())
        .spawn(move || {
            let mut failed = Failed::new();
            let mut catalog = None;
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                if !listed(&repo).unwrap_or_default().is_empty() {
                    if catalog.is_none() {
                        catalog = Catalog::open_repo(&repo).map_err(|e| eprintln!("standing jobs aren't looked at for now: {e}")).ok();
                    }
                    if let Some(catalog) = &catalog
                        && let Err(e) = pass(&repo, catalog, &mut failed)
                    {
                        eprintln!("standing jobs weren't all looked at: {e}");
                    }
                }
                while !stop.load(Ordering::Relaxed) && started.elapsed() < EVERY {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        })
        .map_err(|e| eprintln!("standing jobs aren't looked at: {e}"))
        .ok();
}
