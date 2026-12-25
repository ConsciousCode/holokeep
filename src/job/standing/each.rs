//! A standing job run on each file of a folder, and what each made put in a
//! folder like it.
//!
//! What a file's job made may say something of the file too, which is said
//! of it as claims, by the machine running it: `attrs.toml`'s values as its
//! attributes, named `hk.`, the standing job's name and theirs; and the
//! lines of `tags` as its tags. A file first tagged so is tagged
//! `unreviewed` as well, and while it is, tags the job gives in place of
//! others take theirs; once someone's taken `unreviewed` away, its tags are
//! left as they are. Which tags the job gave is said too, as `job.`, its
//! name and `.tags`: not `hk.`, so it goes where the tags go when the file's
//! saved, and the tags someone gave it before are never taken away.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use super::Here;
use super::super::{Ended, Job};
use crate::cid::{CidRef as _, Cidv1};
use crate::claim::{self, Value};
use crate::dag::{DagLink, DirLayoutBuilder as _, DirLayoutStrategy as _};
use crate::export::{self, Kind};
use crate::import::Importer;
use crate::model::Link;
use crate::store::merge::Putting;
use crate::store::{Catalog, Result};
use crate::unixfs::Meta;

/// The longest a look spends running one standing job's files, before
/// what's made so far is put where it goes, and others have their turn.
const WHILE: Duration = Duration::from_secs(30);

/// The most folders whose making is remembered, before it's all let go.
const MADE_MOST: usize = 100_000;

/// How long a file whose job couldn't be run waits to be tried again,
/// first: twice as long each time after, up to `RETRY_MOST`.
const RETRY: Duration = Duration::from_mins(1);
const RETRY_MOST: Duration = Duration::from_hours(24);

/// What a file's job says of it, in what it made, as attributes and tags.
const ATTRS: &str = "attrs.toml";
const TAGS: &str = "tags";

/// The most read of either.
const SAID_MOST: usize = 64 << 10;

/// The tag of what a job's tagged that no one's looked over yet.
pub const UNREVIEWED: &str = "unreviewed";

/// What's remembered of standing jobs' folders from one look to the next.
#[derive(Debug, Default)]
pub struct Made {
    /// What's been made of folders whose every file's job had been run: by
    /// the job but for the file, the folder and its path, what was made of
    /// it. So a folder that's the same as at the last look isn't walked
    /// again.
    folders: HashMap<(Vec<u8>, Vec<u8>, String), Link>,
    /// Files' jobs that couldn't be run, as when a model couldn't be asked,
    /// by the job's CID: when to try again, and how long that was waited.
    /// So one file that can't be run is tried again now and then, not at
    /// every look, and the rest go on without it.
    failed: HashMap<Vec<u8>, (Instant, Duration)>,
}

/// A look at one standing job's folder.
pub struct Each<'a> {
    here: Here<'a>,
    catalog: &'a Catalog,
    /// The standing job's name.
    standing: &'a str,
    /// The job each file's is, but for the file.
    job: &'a Job,
    /// What the file's given as.
    name: &'a str,
    made: &'a mut Made,
    until: Instant,
    ran: usize,
}

impl<'a> Each<'a> {
    pub fn new(here: Here<'a>, standing: &'a str, job: &'a Job, name: &'a str, made: &'a mut Made) -> Self {
        if made.folders.len() > MADE_MOST {
            made.folders.clear();
        }
        Self { here, catalog: here.catalog, standing, job, name, made, until: Instant::now().checked_add(WHILE).unwrap_or_else(Instant::now), ran: 0 }
    }

    /// What's been made of a folder's files, as a folder like it, and how
    /// many jobs were run to make it.
    pub fn folder(mut self, folder: &Link) -> Result<(Link, usize)> {
        let (made, _) = self.dir(folder, "")?;
        Ok((made.cid.into(), self.ran))
    }

    /// What's been made of a directory's files, at a path in the folder,
    /// and whether all of them have been run.
    fn dir(&mut self, dir: &Link, path: &str) -> Result<(DagLink, bool)> {
        let key = (self.job.cid().to_bytes(), dir.to_bytes(), path.to_owned());
        if let Some(made) = self.made.folders.get(&key) {
            return Ok((link(made), true));
        }
        let mut entries = BTreeMap::new();
        let mut all = true;
        for entry in export::list(self.catalog, dir)? {
            // A path that isn't text can't be said to a program
            let Ok(name) = String::from_utf8(entry.name.clone()) else {
                continue;
            };
            let at = if path.is_empty() { name } else { format!("{path}/{name}") };
            let made = match export::stat(self.catalog, &entry.cid)? {
                Kind::Directory(_) => {
                    let (made, done) = self.dir(&entry.cid, &at)?;
                    all &= done;
                    Some(made).filter(|made| !empty(self.catalog, &made.cid.clone().into()))
                },
                Kind::File(..) => match self.file(&entry.cid, &at)? {
                    Came::Later => {
                        all = false;
                        None
                    },
                    Came::Nothing => None,
                    Came::Made(made) => Some(link(&made)),
                },
                Kind::Symlink(_) => None,
            };
            if let Some(made) = made {
                entries.insert(entry.name, made);
            }
        }
        let mut built = Importer::default().directory.builder();
        let mut sink = Putting(self.catalog);
        for (name, made) in entries {
            built.add_link(name, made, &mut sink)?;
        }
        built.set_meta(Meta::default());
        let built = built.finalize(&mut sink)?;
        if all {
            self.made.folders.insert(key, built.cid.clone().into());
        }
        Ok((built, all))
    }

    /// What's come of a file's job. One that can't be run is said, with
    /// the file's path, and left till later, waiting longer each time.
    fn file(&mut self, file: &Link, at: &str) -> Result<Came> {
        let mut job = self.job.clone();
        job.inputs.insert(self.name.to_owned(), file.clone());
        job.args.push(at.to_owned());
        let id = job.cid().to_bytes();
        if super::had(self.catalog, &job.cid())?.is_none() {
            let now = Instant::now();
            if now >= self.until || self.made.failed.get(&id).is_some_and(|(next, _)| now < *next) {
                return Ok(Came::Later);
            }
        }
        let (ran, done) = match super::ran(self.here, self.standing, &job) {
            Ok(ran) => ran,
            Err(e) => {
                let wait = self.made.failed.get(&id).map_or(RETRY, |(_, waited)| waited.saturating_mul(2).min(RETRY_MOST));
                eprintln!("standing job {}: {at}: {e}; tried again in {}", self.standing, crate::config::duration_text(wait));
                self.made.failed.insert(id, (Instant::now().checked_add(wait).unwrap_or_else(Instant::now), wait));
                return Ok(Came::Later);
            },
        };
        self.made.failed.remove(&id);
        self.ran = self.ran.saturating_add(usize::from(done));
        if ran.ended != Ended::Exit(0) || empty(self.catalog, &ran.out) {
            return Ok(Came::Nothing);
        }
        if let Err(why) = self.say(file, &ran.out) {
            eprintln!("standing job {}: {at}: what it said of it isn't said: {why}", self.standing);
        }
        Ok(Came::Made(ran.out))
    }

    /// What a file's job made of it in `attrs.toml` and `tags`, said of it.
    fn say(&self, file: &Link, out: &Link) -> std::result::Result<(), String> {
        let failed = |e: crate::store::Error| e.to_string();
        if let Some(text) = said(self.catalog, out, ATTRS) {
            let table: toml::Table = toml::from_str(&text).map_err(|e| format!("{ATTRS}: {e}"))?;
            let mut attrs = Vec::new();
            crate::view::wasm::flat_attrs(&format!("{}{}", claim::Attr::WORKED_OUT, self.standing), table, &mut attrs).map_err(|why| format!("{ATTRS}: {why}"))?;
            for (name, value) in attrs {
                self.catalog.set_attr(file, &name, Some(value)).map_err(failed)?;
            }
        }
        if let Some(text) = said(self.catalog, out, TAGS) {
            let mut tags: Vec<String> = Vec::new();
            for tag in text.lines().map(str::trim).filter(|tag| !tag.is_empty()) {
                if claim::tag(tag).is_none() || tag.contains(char::is_whitespace) {
                    return Err(format!("{TAGS}: {tag:?} can't be a tag"));
                }
                if !tags.iter().any(|had| had == tag) {
                    tags.push(tag.to_owned());
                }
            }
            self.tag(file, &tags).map_err(failed)?;
        }
        Ok(())
    }

    /// Tag a file as its job says, as the module says.
    fn tag(&self, file: &Link, tags: &[String]) -> Result<()> {
        let claims = self.catalog.claims().ok_or(crate::store::Error::NoClaims)?;
        let record = format!("job.{}.tags", self.standing);
        let has: HashSet<Vec<u8>> = claims.tags(file.multihash())?.iter().map(Link::to_bytes).collect();
        let unreviewed = claim::tag(UNREVIEWED).ok_or(crate::store::Error::NoClaims)?;
        let pending = has.contains(&unreviewed.to_bytes());
        let gave: Option<Vec<String>> = self.catalog.attrs_of(file.multihash())?.remove(&record)
            .and_then(|heads| heads.into_iter().next())
            .map(|(_, attr)| match attr.value() {
                Some(Value::Text(text)) => text.split_whitespace().map(str::to_owned).collect(),
                _ => Vec::new(),
            });
        if gave.is_some() && !pending {
            return Ok(());
        }
        // What it gave before stays while it's still said and still there:
        // one someone's taken away isn't given again
        let gave = gave.unwrap_or_default();
        let mut given = Vec::new();
        for tag in &gave {
            let Some(cid) = claim::tag(tag) else { continue };
            if !tags.contains(tag) {
                self.catalog.untag(file, &cid)?;
            } else if has.contains(&cid.to_bytes()) {
                given.push(tag.clone());
            }
        }
        for tag in tags.iter().filter(|tag| !gave.contains(tag)) {
            if let Some(cid) = claim::tag(tag).filter(|cid| !has.contains(&cid.to_bytes())) {
                self.catalog.tag(file, &cid)?;
                given.push(tag.clone());
            }
        }
        // Only a file first tagged gets here not pending
        if !pending {
            self.catalog.tag(file, &unreviewed)?;
        }
        self.catalog.set_attr(file, &record, Some(Value::Text(given.join(" "))))?;
        Ok(())
    }
}

/// The text of a file a job made, by its name, if it's there and not too
/// long to be what it says.
fn said(catalog: &Catalog, out: &Link, name: &str) -> Option<String> {
    let entry = export::list(catalog, out).ok()?.into_iter().find(|entry| entry.name == name.as_bytes())?;
    let bytes = export::read_at(catalog, &entry.cid, 0, SAID_MOST).ok()?;
    String::from_utf8(bytes).ok()
}

/// What's come of a file's job, at a look.
enum Came {
    /// It's yet to be run, as the look's run long enough, or it couldn't
    /// be and waits to be tried again.
    Later,
    /// It failed, or made nothing.
    Nothing,
    Made(Link),
}

/// Whether a directory's empty.
fn empty(catalog: &Catalog, dir: &Link) -> bool {
    export::list(catalog, dir).is_ok_and(|entries| entries.is_empty())
}

/// A link to what's made, for a directory of them.
fn link(made: &Link) -> DagLink { DagLink { cid: Cidv1::from(made.clone()), tsize: 0, filesize: 0 } }
