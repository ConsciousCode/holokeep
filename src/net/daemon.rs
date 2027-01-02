//! `hk node run`: the process which owns this node's place in the mesh.
//!
//! Commands which only read and write the repo open its database
//! directly, as before; `SQLite`'s WAL lets them alongside the daemon. Those
//! which need the mesh ask the daemon, over a Unix socket in the repo: a
//! line naming the command, answered by lines until the daemon hangs up.
//!
//! Everything runs on one thread, the catalog's database included, so the
//! storage code stays synchronous.
//!
//! The socket knows who's asking, by uid. The repo's owner, whose the
//! daemon is, may ask anything, as may root; with `--shared`, the host's
//! other users may connect too, to fetch and to say and see things as
//! their own accounts (`as` and a command, see `account`), the repo
//! signing for each with a key of its own, kept in `accounts/`.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use libp2p::Multiaddr;
use sha2::Digest as _;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::net::unix::OwnedWriteHalf;

use super::mesh::{self, Error, Members, Place, Result, unless_busy};
use super::durability::Report;
use super::node::{AuditId, Event, FetchId, Node, TrimId};
use crate::cid::CidRef as _;
use crate::store::{Db, ExternalFile, Mount};

/// The daemon's socket, in the repo.
const SOCKET: &str = "node.sock";

/// Where a node listens unless told otherwise.
pub const LISTEN: &str = "/ip4/0.0.0.0/tcp/4011";

/// Where a node listens for clients, if it's to, unless told otherwise.
pub const LISTEN_CLIENTS: &str = "/ip4/0.0.0.0/tcp/4012";

/// Where a door listens, by default (see `door`).
pub const LISTEN_DOOR: &str = "/ip4/0.0.0.0/tcp/4013";

/// Where a node listens: for members, and for clients, if it's to.
#[derive(Debug, Clone)]
pub struct Listen {
    pub members: Multiaddr,
    pub clients: Option<Multiaddr>,
}

/// How often to dial members which aren't connected and are due to be,
/// each waiting longer after each failed dial (see `Node::dial_members`),
/// and to notice members of what's been written since, if anything has.
const REDIAL: Duration = Duration::from_secs(2);

/// How often to notice members of structure which arrived, such as from
/// commands run since.
/// How long the daemon waits for another writer, as a big import, before
/// leaving what it was doing to try again: not long, since it's all it can
/// do meanwhile, and members would take it for gone.
const WRITER_WAIT: Duration = Duration::from_secs(1);

const ANNOUNCE: Duration = Duration::from_secs(10);

/// How long after starting to begin the trickle, so members have
/// connected.
const SETTLE: Duration = Duration::from_secs(5);

/// How often to collect garbage from a sample of what's here, when
/// collecting.
const COLLECT: Duration = Duration::from_mins(1);

/// How long after, if there's more due than it had a turn for: long enough
/// that the node's mostly free for what else it's asked.
const COLLECT_MORE: Duration = Duration::from_secs(2);

/// How long after starting to look for what's been lost, and how often after
/// that: it writes claims that go to members, so it's no hurry.
const LOST_SCAN_FIRST: Duration = Duration::from_mins(10);
const LOST_SCAN: Duration = Duration::from_hours(24);

/// Watches the directories of files imported in place, sending the path of
/// whatever changes in them; a file is watched through its directory since
/// editors often replace rather than write. What a watch misses, the
/// trickle's sample notices in time.
struct Watch {
    watcher: Option<notify::RecommendedWatcher>,
    dirs: HashSet<PathBuf>,
    /// The paths watched with `hk watch`, as of when their directories
    /// were last looked for.
    watched: Vec<PathBuf>,
}

impl Watch {
    fn new(changes: tokio::sync::mpsc::UnboundedSender<PathBuf>) -> Self {
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // Reads, ours included, change nothing
            if let Ok(event) = event
                && !matches!(event.kind, notify::EventKind::Access(_))
            {
                for path in event.paths {
                    let _ = changes.send(path);
                }
            }
        });
        let watcher = watcher.map_err(|e| eprintln!("not watching files imported in place: {e}")).ok();
        Self { watcher, dirs: HashSet::new(), watched: Vec::new() }
    }

    /// Watch a directory too.
    fn add_dir(&mut self, dir: &Path) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        if self.dirs.insert(dir.to_owned()) {
            use notify::Watcher as _;
            if let Err(e) = watcher.watch(dir, notify::RecursiveMode::NonRecursive) {
                eprintln!("not watching {}: {e}", dir.display());
            }
        }
    }

    /// Watch every directory in what `hk watch` watches, an empty one or
    /// one with nothing imported yet included, so what's new in it is
    /// noticed: if what's watched has changed, or `again` says to look in
    /// one of them afresh, as once it's imported again. Returns what's
    /// newly watched, which may have changed before it was.
    fn add_watched(&mut self, catalog: &crate::store::Catalog, again: Option<&Path>) -> Result<Vec<PathBuf>> {
        let watches = catalog.watches()?;
        let paths: Vec<PathBuf> = watches.iter().map(|watch| watch.path.clone()).collect();
        let changed = paths != self.watched;
        let new: Vec<PathBuf> = paths.iter().filter(|path| !self.watched.contains(path)).cloned().collect();
        for watch in &watches {
            if !changed && again != Some(watch.path.as_path()) {
                continue;
            }
            if !watch.path.is_dir() {
                if let Some(dir) = watch.path.parent() {
                    self.add_dir(dir);
                }
                continue;
            }
            let mut pending = vec![watch.path.clone()];
            while let Some(dir) = pending.pop() {
                self.add_dir(&dir);
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let hidden = entry.file_name().as_encoded_bytes().starts_with(b".");
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) && (watch.hidden || !hidden) {
                        pending.push(entry.path());
                    }
                }
            }
        }
        self.watched = paths;
        Ok(new)
    }

    /// Watch the directories of these files too.
    fn add(&mut self, files: &[ExternalFile]) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        for dir in files.iter().filter_map(|file| file.path.parent()) {
            if self.dirs.insert(dir.to_owned()) {
                use notify::Watcher as _;
                // Tried once; the trickle covers it otherwise
                if let Err(e) = watcher.watch(dir, notify::RecursiveMode::NonRecursive) {
                    eprintln!("not watching {}: {e}", dir.display());
                }
            }
        }
    }
}

/// How long after a mount's changed to import it again, so a write in
/// progress can finish.
const SETTLE_WRITE: Duration = Duration::from_secs(2);

/// What's mounted being imported again as it changes, each on a blocking
/// thread with its own connection to the repo, so the node carries on.
struct Remounts {
    dir: PathBuf,
    /// Anchors being imported again.
    pending: HashSet<Vec<u8>>,
    done: tokio::sync::mpsc::UnboundedSender<(Mount, std::result::Result<crate::model::Link, String>)>,
}

impl Remounts {
    /// Import again whatever's mounted over these paths, unless it's on its
    /// way already.
    fn changed(&mut self, node: &Node, paths: &[PathBuf]) -> Result<()> {
        for path in paths {
            for mount in node.catalog().mounts_over(path)? {
                // What's written through `hk mount` is imported by it, once
                // what's being written is closed, not part way through
                if mount.overlay || !self.pending.insert(mount.anchor.to_bytes()) {
                    continue;
                }
                let (dir, done) = (self.dir.clone(), self.done.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(SETTLE_WRITE).await;
                    let importing = mount.clone();
                    let root = tokio::task::spawn_blocking(move || {
                        let mut catalog = crate::store::Catalog::open_repo(&dir).map_err(|e| e.to_string())?;
                        let was = catalog.anchor_value(&importing.anchor).map_err(|e| e.to_string())?;
                        let root = catalog.remount(&importing).map_err(|e| e.to_string())?;
                        let fresh = crate::tags::sniff::fresh(&catalog, was.as_ref(), &root);
                        if let Err(e) = catalog.batch(|catalog| crate::tags::reading::note_new(catalog, &fresh)) {
                            eprintln!("what's new in {} wasn't tagged: {e}", importing.path.display());
                        }
                        Ok(root)
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    let _ = done.send((mount, root));
                });
            }
        }
        Ok(())
    }

    fn finished(&mut self, mount: &Mount, root: &std::result::Result<crate::model::Link, String>) {
        self.pending.remove(&mount.anchor.to_bytes());
        match root {
            Ok(root) => eprintln!("{} is {root} now, as {} says", mount.path.display(), mount.anchor),
            Err(e) => eprintln!("{} couldn't be imported again, so {} stays as it was: {e}", mount.path.display(), mount.anchor),
        }
    }
}

/// Someone on the control socket waiting for something to finish.
#[derive(Debug, Clone, Copy)]
enum Waiter {
    Fetch(FetchId),
    Ask(super::node::AskId),
    Audit(AuditId),
    Trim(TrimId),
    Check(super::check::CheckId),
}

/// Parse a size: bytes, or with a K, M, G or T suffix, in powers of two.
pub fn parse_size(text: &str) -> std::result::Result<u64, String> {
    crate::config::parse_size(text)
}

/// The members of the repo's mesh, as this node knows them.
pub fn members(place: &Place) -> Result<Members> {
    Members::open(Db::open(&place.repo.join("blocks.db"))?, &place.mesh)
}

/// The daemon's socket: in the repo, unless the path is too long for a
/// socket (about a hundred bytes), then in the temporary directory, named
/// for the repo.
fn socket(place: &Place) -> PathBuf {
    let dir = place.dir();
    let path = dir.join(SOCKET);
    if path.as_os_str().len() < 100 {
        return path;
    }
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    let hash = sha2::Sha256::digest(dir.as_os_str().as_encoded_bytes());
    let name = hash.iter().take(8).fold(String::new(), |mut name, byte| {
        let _ = write!(name, "{byte:02x}");
        name
    });
    std::env::temp_dir().join(format!("hk-{name}.sock"))
}

/// Ask the running daemon something, or None if there isn't one.
pub fn ask(place: &Place, command: &str) -> Result<Option<Vec<String>>> {
    ask_within(place, command, Some(Duration::from_secs(10)))
}

/// Ask the running daemon something which may take a while, such as
/// fetching a DAG: as long as it takes.
pub fn ask_patiently(place: &Place, command: &str) -> Result<Option<Vec<String>>> {
    ask_within(place, command, None)
}

/// The most blocks one `fetch_blocks` asks the daemon for at once.
pub const FETCH_BLOCKS: usize = 1024;

/// Have the running daemon fetch just these blocks, not what they link
/// to: how many it fetched and the CIDs no connected member had, or None
/// if it isn't running.
pub fn fetch_blocks(place: &Place, blocks: &[crate::model::Link]) -> Result<Option<(usize, Vec<String>)>> {
    let (mut fetched, mut missing) = (0usize, Vec::new());
    for chunk in blocks.chunks(FETCH_BLOCKS) {
        let words: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        let Some(lines) = ask_patiently(place, &format!("fetch-blocks {}", words.join(" ")))? else {
            return Ok(None);
        };
        let (n, gone) = fetched_of(lines)?;
        fetched = fetched.saturating_add(n);
        missing.extend(gone);
    }
    Ok(Some((fetched, missing)))
}

/// Have the running daemon ask a model through the user's other machines:
/// a request, as JSON, and the answer's block, or why none could answer;
/// or None if it isn't running.
pub fn ask_model(place: &Place, request: &[u8]) -> Result<Option<std::result::Result<Vec<u8>, String>>> {
    let request = std::str::from_utf8(request).map_err(|_| Error::Invalid("a request is JSON".into()))?;
    if request.contains('\n') {
        return Err(Error::Invalid("a request is JSON on one line".into()));
    }
    let Some(lines) = ask_patiently(place, &format!("ask-model {request}"))? else {
        return Ok(None);
    };
    for line in lines {
        if let Some(block) = line.strip_prefix("answer ") {
            return multibase::decode(block.trim()).map(|(_, block)| Some(Ok(block))).map_err(|e| Error::Invalid(format!("the node's answer isn't one: {e}")));
        }
        if let Some(why) = line.strip_prefix("error: ") {
            return Ok(Some(Err(why.to_owned())));
        }
        if line.starts_with("unknown command") {
            return Ok(Some(Err("the running node is older than this hk, and asks no model: restart `hk node run`".to_owned())));
        }
    }
    Ok(Some(Err("the node said nothing of it".to_owned())))
}

/// What a job's run through: the running daemon, fetching what isn't here
/// and asking what models this machine has none for.
pub fn through(place: &Place) -> crate::job::Through {
    let (fetching, asking) = (place.clone(), place.clone());
    crate::job::Through {
        fetch: std::sync::Arc::new(move |cids: &[crate::model::Link]| fetch_blocks(&fetching, cids).is_ok_and(|fetched| fetched.is_some())),
        ask: std::sync::Arc::new(move |request: &[u8]| match ask_model(&asking, request) {
            Ok(Some(answered)) => answered,
            Ok(None) => Err("no node is running here to ask through".to_owned()),
            Err(e) => Err(e.to_string()),
        }),
    }
}

/// Have the running daemon fetch the DAG under a root: how many blocks it
/// fetched and the CIDs no connected member had, or None if it isn't
/// running.
pub fn fetch(place: &Place, root: &crate::model::Link) -> Result<Option<(usize, Vec<String>)>> {
    let Some(lines) = ask_patiently(place, &format!("fetch {root}"))? else {
        return Ok(None);
    };
    fetched_of(lines).map(Some)
}

/// What the daemon said it fetched, and what was missing.
fn fetched_of(lines: Vec<String>) -> Result<(usize, Vec<String>)> {
    let (mut fetched, mut missing) = (None, Vec::new());
    for line in lines {
        if let Some(n) = line.strip_prefix("fetched ") {
            fetched = n.trim().parse().ok();
        } else if let Some(cid) = line.strip_prefix("missing ") {
            missing.push(cid.trim().to_owned());
        } else if line.starts_with("unknown command") {
            // A daemon from before fetching, still running after an upgrade
            return Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into()));
        } else if let Some(e) = line.strip_prefix("error: ") {
            return Err(Error::Invalid(e.to_owned()));
        }
    }
    let fetched = fetched.ok_or_else(|| Error::Invalid("the node hung up without saying what it fetched".into()))?;
    Ok((fetched, missing))
}

/// Have the running daemon fetch these from Amino: how many it fetched, and
/// what it couldn't, or None if it isn't running.
///
/// With `dag`, the whole DAGs under them; what's fetched is shared back
/// unless not to be.
pub fn amino_fetch(place: &Place, roots: &[crate::model::Link], dag: bool, share: bool) -> Result<Option<(usize, Vec<String>)>> {
    let words: Vec<String> = roots.iter().map(ToString::to_string).collect();
    let command = format!("amino-fetch {} {} {}", if dag { "dag" } else { "blocks" }, if share { "share" } else { "private" }, words.join(" "));
    let Some(lines) = ask_patiently(place, &command)? else {
        return Ok(None);
    };
    fetched_of(lines).map(Some)
}

/// Have the running daemon audit now, as many failures to lose a block as
/// it's run with unless said: what it reported, or None if it isn't
/// running.
pub fn audit(place: &Place, copies: Option<usize>) -> Result<Option<Report>> {
    let command = copies.map_or_else(|| "audit".to_owned(), |copies| format!("audit {copies}"));
    let Some(lines) = ask_patiently(place, &command)? else {
        return Ok(None);
    };
    let mut report = None;
    for line in lines {
        let mut words = line.split_whitespace();
        if words.next() == Some("audited") {
            let mut number = || words.next().and_then(|n| n.parse().ok()).unwrap_or_default();
            report = Some(Report { advertised: number(), copied: number(), short: number(), here: number() });
        } else if line.starts_with("unknown command") {
            return Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into()));
        } else if let Some(e) = line.strip_prefix("error: ") {
            return Err(Error::Invalid(e.to_owned()));
        }
    }
    report.map(Some).ok_or_else(|| Error::Invalid("the node hung up without saying what it audited".into()))
}

/// The most blocks one `copies` asks the daemon about at once.
const COPIES_BLOCKS: usize = 1024;

/// What the daemon says of who holds blocks.
#[derive(Debug, Clone, Default)]
pub struct Copies {
    /// The copies it runs with, where no keep says.
    pub copies: usize,
    /// Whether copies here count: not a client's.
    pub own: bool,
    pub known: crate::health::Known,
}

/// Have the running daemon say who holds these blocks, of the members it
/// knows of, asking as said; or None if it isn't running.
pub fn copies(place: &Place, cids: &[crate::model::Link], asking: super::check::Asking) -> Result<Option<Copies>> {
    let mut all = Copies::default();
    for chunk in cids.chunks(COPIES_BLOCKS) {
        let words: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        let Some(lines) = ask_patiently(place, &format!("copies {} {}", asking.word(), words.join(" ")))? else {
            return Ok(None);
        };
        let mut done = false;
        for line in lines {
            let mut fields = line.split('\t');
            match fields.next() {
                Some("copies") => all.copies = fields.next().and_then(|n| n.parse().ok()).unwrap_or_default(),
                Some("own") => all.own = fields.next() == Some("yes"),
                Some("seen") => {
                    let (Some(key), Some(peer), Some(seen), Some(label)) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
                        continue;
                    };
                    let (Some(key), Some(label), Ok(seen)) = (crate::health::unhex(key), crate::health::unhex(label), seen.parse()) else {
                        continue;
                    };
                    let replica = crate::store::Replica { label, risks: fields.map(str::to_owned).collect() };
                    all.known.elsewhere.entry(key).or_default().push(crate::health::Elsewhere { peer: peer.to_owned(), replica, seen });
                },
                Some("asked") => all.known.asked.extend(fields.next().map(str::to_owned)),
                Some("unanswered") => all.known.unanswered.extend(fields.next().map(str::to_owned)),
                Some("unasked") => all.known.unasked.extend(fields.next().map(str::to_owned)),
                Some("connected") => all.known.connected = all.known.connected.max(fields.next().and_then(|n| n.parse().ok()).unwrap_or_default()),
                Some("checked") => done = true,
                _ if line.starts_with("unknown command") => {
                    return Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into()));
                },
                _ => {
                    if let Some(e) = line.strip_prefix("error: ") {
                        return Err(Error::Invalid(e.to_owned()));
                    }
                },
            }
        }
        if !done {
            return Err(Error::Invalid("the node hung up without saying who holds what".into()));
        }
    }
    let unanswered = all.known.unanswered.clone();
    all.known.asked.retain(|peer| !unanswered.contains(peer));
    all.known.node = true;
    Ok(Some(all))
}

/// What a check found, as the control socket says it.
fn checked(known: &crate::health::Known) -> String {
    let mut out = String::new();
    for (key, copies) in &known.elsewhere {
        for copy in copies {
            let _ = write!(out, "seen\t{}\t{}\t{}\t{}", crate::health::hex(key), copy.peer, copy.seen, crate::health::hex(&copy.replica.label));
            for risk in &copy.replica.risks {
                let _ = write!(out, "\t{risk}");
            }
            out.push('\n');
        }
    }
    for peer in &known.asked {
        let _ = writeln!(out, "asked\t{peer}");
    }
    for peer in &known.unanswered {
        let _ = writeln!(out, "unanswered\t{peer}");
    }
    for peer in &known.unasked {
        let _ = writeln!(out, "unasked\t{peer}");
    }
    let _ = writeln!(out, "connected\t{}", known.connected);
    out.push_str("checked\n");
    out
}

/// Have the running daemon let go of whatever the mesh can spare of what's
/// here, pressed or not: (considered, dropped, freed), or None if it isn't
/// running.
pub fn trim(place: &Place) -> Result<Option<super::trim::Report>> {
    let Some(lines) = ask_patiently(place, "trim")? else {
        return Ok(None);
    };
    for line in lines {
        let mut words = line.split_whitespace();
        if words.next() == Some("trimmed") {
            let mut number = || words.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or_default();
            let (considered, dropped, freed, handed, public, moved, seconds) = (number(), number(), number(), number(), number(), number(), number());
            return Ok(Some(super::trim::Report {
                considered: usize::try_from(considered).unwrap_or_default(),
                dropped: usize::try_from(dropped).unwrap_or_default(),
                handed: usize::try_from(handed).unwrap_or_default(),
                freed,
                public: usize::try_from(public).unwrap_or_default(),
                moved: usize::try_from(moved).unwrap_or_default(),
                seconds: usize::try_from(seconds).unwrap_or_default(),
            }));
        }
        if line.starts_with("unknown command") {
            return Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into()));
        }
    }
    Err(Error::Invalid("the node hung up without saying what it trimmed".into()))
}

/// Take a member to be reached at these addresses too, through the
/// running daemon, which dials it and tells the members connected, if
/// there is one, or else here, for the daemon to dial when it starts.
pub fn reach(place: &Place, peer: &libp2p::PeerId, addrs: &[libp2p::Multiaddr]) -> Result<()> {
    let said: Vec<String> = addrs.iter().map(ToString::to_string).collect();
    let Some(lines) = ask(place, &format!("reach {peer} {}", said.join(" ")))? else {
        let members = members(place)?;
        if !members.contains(peer)? {
            return Err(Error::Invalid(format!("{peer} isn't a member")));
        }
        for addr in addrs {
            members.add_addr(peer, addr)?;
        }
        return Ok(());
    };
    match lines.first().map(String::as_str) {
        Some("noted") => Ok(()),
        Some(line) if line.starts_with("unknown command") => Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into())),
        Some(line) => Err(Error::Invalid(line.trim_start_matches("error: ").to_owned())),
        None => Err(Error::Invalid("the node hung up without answering".into())),
    }
}

/// No longer take a peer for a member of this mesh, through the running
/// daemon, if there is one, or else here.
pub fn forget(place: &Place, peer: &libp2p::PeerId) -> Result<()> {
    let Some(lines) = ask(place, &format!("forget {peer}"))? else {
        let members = members(place)?;
        if let Some(genesis) = members.genesis()?
            && let Some(state) = crate::store::Catalog::open_repo(&place.repo)?.grant_state(&genesis)?
            && crate::keys::from_peer_id(&peer.to_string()).is_some_and(|key| state.holders().iter().any(|(who, held)| *who == key && held.iter().any(|c| c == crate::grants::CLIENT)))
        {
            return Err(Error::Invalid(format!("the mesh's grants say {peer} is a client: take that away with `hk node grant rm {peer} /mesh/client`")));
        }
        if members.remove_client(peer)? {
            return Ok(());
        }
        if let Some(genesis) = members.genesis()?
            && let Some(state) = crate::store::Catalog::open_repo(&place.repo)?.grant_state(&genesis)?
            && crate::keys::from_peer_id(&peer.to_string()).is_some_and(|key| state.holders().iter().any(|(who, held)| *who == key && held.iter().any(|c| c == crate::grants::MACHINE)))
        {
            return Err(Error::Invalid(format!("the mesh's grants say {peer} is one of its machines: take that away with `hk node grant rm {peer} /mesh/machine`")));
        }
        if !members.forget(peer)? {
            return Err(Error::Invalid(format!("{peer} isn't a member")));
        }
        return super::durability::Sightings::open(Db::open(&place.repo.join("blocks.db"))?)?.forget_peer(peer);
    };
    match lines.first().map(String::as_str) {
        Some("forgotten") => Ok(()),
        Some(line) if line.starts_with("unknown command") => Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into())),
        Some(line) => Err(Error::Invalid(line.trim_start_matches("error: ").to_owned())),
        None => Err(Error::Invalid("the node hung up without saying".into())),
    }
}

/// Have the running daemon collect garbage from everything here now: what
/// it did, or None if it isn't running.
///
/// What it condemns is let go of only once its grace is up and every
/// member's said it doesn't keep it.
pub fn collect(place: &Place) -> Result<Option<super::collect::Report>> {
    let Some(lines) = ask_patiently(place, "collect")? else {
        return Ok(None);
    };
    for line in lines {
        let mut words = line.split_whitespace();
        if words.next() == Some("collected") {
            let mut number = || words.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or_default();
            let (condemned, pardoned, collected, freed) = (number(), number(), number(), number());
            let count = |n: u64| usize::try_from(n).unwrap_or_default();
            return Ok(Some(super::collect::Report { condemned: count(condemned), pardoned: count(pardoned), collected: count(collected), freed }));
        }
        if line.starts_with("unknown command") {
            return Err(Error::Invalid("the running node is older than this hk: restart `hk node run`".into()));
        }
    }
    Err(Error::Invalid("the node hung up without saying what it collected".into()))
}

fn ask_within(place: &Place, command: &str, time: Option<Duration>) -> Result<Option<Vec<String>>> {
    let Ok(mut stream) = UnixStream::connect(socket(place)) else {
        return Ok(None);
    };
    stream.set_read_timeout(time)?;
    writeln!(stream, "{command}")?;
    let lines = BufReader::new(stream).lines().collect::<std::io::Result<_>>()?;
    Ok(Some(lines))
}

/// Open the node of a place, waiting out whatever else is writing to the
/// database, as a mount committing what the one before left may be for
/// some while: nothing's done till the node's open anyway. Given up on,
/// the daemon exited and took the mount with it, its commit undone, and
/// each start did the same.
async fn open_node_patiently(place: &Place) -> Result<(Node, bool)> {
    let mut said = false;
    loop {
        match open_node(place) {
            Err(e) if e.is_busy() => {
                if !said {
                    eprintln!("waiting to start, something else writing to the database");
                    said = true;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            },
            opened => return opened,
        }
    }
}

/// The node for a mesh, acting for the account it's for.
/// Open the node of a place, and say whether it's alone: a repo in no
/// mesh yet still runs its main node, for what it does on its own, such
/// as watching files imported in place, with a swarm key of its own no
/// one has, kept nowhere, so it isn't in a mesh by running.
fn open_node(place: &Place) -> Result<(Node, bool)> {
    let dir = place.repo.as_path();
    let key = mesh::node_key(dir)?;
    let db = Db::open(&dir.join("blocks.db"))?;
    db.set_wait(WRITER_WAIT);
    let members = Members::open(db, &place.mesh)?;
    // A client has no swarm key, and needs none
    let (swarm_key, alone) = match mesh::swarm_key(&place.dir())? {
        Some(swarm_key) => (swarm_key, false),
        None if members.client_of()?.is_some() => (mesh::fresh_swarm_key()?, false),
        None if place.is_main() => (mesh::fresh_swarm_key()?, true),
        None => return Err(Error::Invalid("this node isn't in that mesh: invite another, or join one".into())),
    };
    // Caught up with its volumes by its thread (`catching_up`), once it's
    // started, not before: through rclone that's minutes, some days
    let mut catalog = crate::store::Catalog::open_repo_as_is(dir)?;
    catalog.wait_for_writers(WRITER_WAIT)?;
    if let Some(machine) = crate::keys::from_peer_id(&key.public().to_peer_id().to_string()) {
        catalog.set_machine(machine);
    }
    // A mesh for another of the host's accounts holds and hears of its repo
    if let Some(uid) = members.account()? {
        catalog.act_for(uid, crate::keys::account_key(dir, uid)?)?;
    }
    // A friend's account takes no more than it's allowed
    if let Some(quota) = members.protected()? {
        catalog.set_quota(quota);
    }
    let tuned = crate::config::Config::load(dir).map_err(|e| Error::Invalid(e.to_string()))?.node(&place.mesh);
    let defaults = super::node::Tunables::default();
    let tunables = super::node::Tunables { ping: tuned.ping.unwrap_or(defaults.ping), idle: tuned.idle.unwrap_or(defaults.idle), relay: tuned.relay.unwrap_or(defaults.relay), ttl: tuned.ttl.unwrap_or(defaults.ttl) };
    if tunables.ttl.is_zero() {
        return Err(Error::Invalid("ttl must be longer than nothing: no copy elsewhere would ever count".into()));
    }
    let mut node = Node::tcp(&key, swarm_key, catalog, members, tunables)?;
    serve_accounts(&mut node, dir)?;
    Ok((node, alone))
}

/// Serve the accounts the mesh is for besides its own, users sharing this
/// machine, each with its key here.
fn serve_accounts(node: &mut Node, dir: &Path) -> Result<()> {
    // Its own account may have a device key of its own now
    let key = crate::keys::account_key(dir, node.catalog().uid())?;
    if node.catalog().signer().map(crate::keys::Key::id) != Some(key.id()) {
        node.catalog_mut().set_signer(key)?;
    }
    let others = node.members().others()?;
    let keys = others.into_iter().map(|uid| Ok((uid, crate::keys::account_key(dir, uid)?))).collect::<Result<Vec<_>>>()?;
    node.serve(keys)
}

/// Name this machine by its hostname, and the account's own key as
/// `<login>@<hostname>`, if they've never been named, so members can tell
/// them apart by more than their keys (see `machine::name_own`).
fn name_self(catalog: &crate::store::Catalog, machine: &libp2p::PeerId) -> Result<()> {
    let Some(key) = crate::keys::from_peer_id(&machine.to_string()) else {
        return Ok(());
    };
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let login = crate::runas::Passwd::host().name(catalog.uid()).map_or_else(|| format!("uid{}", catalog.uid()), str::to_owned);
    for name in crate::machine::name_own(catalog, &key, hostname.trim(), &login)? {
        eprintln!("named a key of this device {name}");
    }
    Ok(())
}

/// Listen and connect to members, and say so, unless alone; or as a
/// client, listening nowhere, connect to its member.
fn start(node: &mut Node, place: &Place, listen: &Listen, alone: bool) -> Result<()> {
    if alone {
        eprintln!("node {} in no mesh yet, alone: watching files imported in place, and collecting what nothing keeps", node.peer_id());
        return Ok(());
    }
    if let Some(member) = node.client_of() {
        if listen.clients.is_some() {
            return Err(Error::Invalid("this node is a client, which has no clients".into()));
        }
        node.dial_members()?;
        eprintln!("node {} a client of {member}", node.peer_id());
        return Ok(());
    }
    if place.is_main()
        && let Err(e) = name_self(node.catalog(), &node.peer_id())
    {
        eprintln!("not naming this device: {e}");
    }
    node.listen(listen.members.clone())?;
    node.listen_over_quic(&listen.members);
    if let Some(clients) = &listen.clients {
        node.listen_for_clients(clients.clone())?;
    }
    node.dial_members()?;
    eprintln!("node {} in mesh {}", node.peer_id(), place.mesh);
    Ok(())
}

/// The socket the node's controlled through, which the host's other users
/// may reach too if `shared`.
fn control_socket(place: &Place, shared: bool) -> Result<UnixListener> {
    let path = socket(place);
    // A socket nothing answers on is left from a daemon that died
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(Error::Invalid(format!("a node is already running on {} in mesh {}", place.repo.display(), place.mesh)));
        }
        std::fs::remove_file(&path)?;
    }
    let control = UnixListener::bind(&path)?;
    if shared {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
    }
    Ok(control)
}

/// A node alone, its swarm's key no member's, made a member of a mesh:
/// started again, as that mesh's node, if it's in one now.
fn join_mesh(place: &Place, listen: &Listen, balance: &Balance) -> Result<Option<Node>> {
    let (mut joined, alone) = open_node(place)?;
    if alone {
        return Ok(None);
    }
    balance.set(&mut joined)?;
    start(&mut joined, place, listen, false)?;
    Ok(Some(joined))
}

/// Answer whoever's asking on the control socket, who'd rather it waited
/// for other writers than failed.
#[allow(clippy::too_many_arguments, reason = "what `answer` takes, and what it's answered into")]
async fn answer_patiently(node: &mut Node, place: &Place, stream: tokio::net::UnixStream, copies: usize, collecting: bool, alone: bool, join: &mut bool, waiting: &mut Waiting) -> Result<()> {
    node.catalog().wait_for_writers(crate::store::WRITER_WAIT)?;
    let answered = answer(node, place, stream, copies, collecting, alone, join).await;
    node.catalog().wait_for_writers(WRITER_WAIT)?;
    match answered {
        Ok(Some((waiter, write))) => waiting.wait(waiter, write),
        Ok(None) => {},
        Err(e) => eprintln!("control: {e}"),
    }
    Ok(())
}

/// Git objects come whole from members: once they've stopped coming for a
/// while, what can be is kept as deltas.
fn git_deltas(node: &Node) {
    if !node.catalog().git_arriving() && node.catalog().git_waiting() {
        match node.catalog().git_deltas() {
            Ok(done) if done.deltas > 0 => eprintln!("git: {} objects kept as deltas, {} commits waiting on more", done.deltas, done.waiting),
            Ok(_) => {},
            Err(e) => eprintln!("git: objects kept whole for now: {e}"),
        }
    }
}

/// Notice a file's changed, or remember to try again if that's busy.
fn notice_change(node: &mut Node, remounts: &mut Remounts, path: PathBuf, again: &mut Vec<PathBuf>) -> Result<()> {
    if let Err(e) = on_change(node, remounts, path.clone()) {
        unless_busy(Err(e), "noticing a change to a file")?;
        again.push(path);
    }
    Ok(())
}

/// Join the mesh this node's been made a member of, if it can now. Returns
/// whether that's been dealt with.
fn join_now(node: &mut Node, alone: &mut bool, place: &Place, listen: &Listen, balance: &Balance) -> Result<bool> {
    match join_mesh(place, listen, balance) {
        Ok(joined) => {
            if let Some(mut joined) = joined {
                // Standing jobs were told of the node that was alone
                joined.succeed(node);
                *node = joined;
                *alone = false;
            }
            Ok(true)
        },
        Err(e) if e.is_busy() => {
            eprintln!("joining waits, the database being busy");
            Ok(false)
        },
        Err(e) => Err(e),
    }
}

/// How the daemon weighs copies against space: what it means to keep at
/// most on each volume, the share of that given to the public, and the
/// chance of a copy being lost.
#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    pub capacities: crate::store::Capacities,
    pub cooperative: f64,
    pub copy_loss: f64,
    /// Makes the copies onto another disk here that audits settle for, off
    /// the node's loop: the main mesh's node's thread (`copying_here`).
    pub copier: Option<crate::store::copying_here::Copier>,
}

impl Balance {
    /// Weigh as this says, on whichever volumes have a capacity, saying
    /// which don't; and refuse to run with none, there being nowhere to
    /// keep copies.
    fn set(&self, node: &mut Node) -> Result<()> {
        node.set_cooperative(self.cooperative);
        node.set_copy_loss(self.copy_loss);
        let loading = node.load_volumes(&self.capacities)?;
        if let Some(copier) = &self.copier {
            node.catalog_mut().set_copying_here(copier.clone());
        }
        if !loading.own {
            eprintln!("warning: the repo's own volume has no capacity set, so it takes no copies: set one as `capacity` under [volume.default] in config.toml, or with --capacity");
        }
        for name in &loading.unstated {
            eprintln!("warning: volume {name} has no capacity set, so it takes no copies: set one as `capacity` under [volume.{name}] in config.toml");
        }
        let known = node.catalog().volume_list()?;
        for volume in known.iter().filter(|volume| !volume.attached) {
            if let Some(path) = &volume.path {
                eprintln!("warning: volume {} isn't found at {}, as if its drive or mount is gone, so it isn't attached: nothing's read from it or written to it till it's there and the node's started again", volume.name, path.display());
            }
        }
        for name in loading.missing.iter().filter(|name| !known.iter().any(|volume| volume.name == **name)) {
            eprintln!("warning: config.toml sets a capacity for volume {name}, but no volume {name} is known");
        }
        if loading.loaded == 0 {
            return Err(Error::Invalid("no volume has a capacity set, so there's nowhere to keep copies: set one as `capacity` under [volume.<name>] in config.toml, as \"50%\" of the room on its filesystem or \"200G\": [volume.default] for the repo's own".into()));
        }
        Ok(())
    }
}

/// Run the node until interrupted, auditing as a trickle that it would
/// take `copies` failures to lose each block it holds.
///
/// Space is weighed as `balance` says: copies here worth less than the
/// space they take are let go of, or handed to members they're worth more
/// to, and copies are sent to members they're worth more to than the
/// space they'd take. If `collecting`, garbage is collected too, a sample at a time.
/// Once interrupted, or terminated, as a service is stopped: by streams
/// made once, which hold a signal that comes while the loop's busy with
/// something else, where one made each time round misses it.
async fn stopped((interrupt, terminate): &mut (tokio::signal::unix::Signal, tokio::signal::unix::Signal)) {
    tokio::select! {
        _ = interrupt.recv() => {},
        _ = terminate.recv() => {},
    }
}

#[allow(clippy::too_many_lines, reason = "the daemon's one loop, an arm for each thing it waits on")]
pub async fn run(place: &Place, listen: Listen, copies: usize, mut balance: Balance, collecting: bool, scanning: bool, shared: bool) -> Result<()> {
    let (mut node, mut alone) = open_node_patiently(place).await?;
    // What's served with persistence on is kept by the main mesh's node,
    // and its threads stop with it
    let persisting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if place.is_main() {
        balance.copier = Some(crate::store::copying_here::run(place.repo.clone(), balance.capacities.clone(), std::sync::Arc::clone(&persisting)));
    }
    balance.set(&mut node)?;
    node.set_repo(place.repo.clone());
    // Mounts reach anchors other nodes serve through the main mesh's node
    let (relayed, mut relays_heard) = tokio::sync::mpsc::unbounded_channel();
    let relay = if place.is_main() { relay_socket(place)? } else { None };
    // Their anchors are kept once the database isn't busy, as it may be
    // while everything starts
    let own = if place.is_main() { serve_own(place)? } else { Vec::new() };
    let mut unkept = own.clone();
    if place.is_main() && !crate::private::closed_to_others(&place.repo) {
        eprintln!("{} may be entered by others: `chmod 700 {0}` keeps its keys and private blocks its owner's", place.repo.display());
    }
    let mut relays = Relays::default();
    start(&mut node, place, &listen, alone)?;
    if place.is_main() {
        crate::served::persist::run(place.repo.clone(), node.peer_id().to_bytes(), std::sync::Arc::clone(&persisting));
        crate::store::rehome::run(place.repo.clone(), std::sync::Arc::clone(&persisting));
        crate::store::catching_up::run(place.repo.clone(), std::sync::Arc::clone(&persisting));
        crate::tags::reading::run(place.repo.clone(), std::sync::Arc::clone(&persisting));
        crate::job::standing::watch(place.repo.clone(), std::sync::Arc::clone(&persisting), node.online(), Some(through(place)), crate::keys::from_peer_id(&node.peer_id().to_string()));
    }
    // What a client holds is a cache: what's lost is its member's to say
    let scanning = scanning && node.client_of().is_none();
    let (control, mut signals) = (control_socket(place, shared)?, (tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?, tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?));
    let mut redial = tokio::time::interval(REDIAL);
    let later = |delay| tokio::time::Instant::now().checked_add(delay).unwrap_or_else(tokio::time::Instant::now);
    let mut trickle = later(SETTLE);
    let mut announce = tokio::time::interval(ANNOUNCE);
    let mut collect = later(SETTLE);
    let mut lost_scan = later(LOST_SCAN_FIRST);
    let mut waiting = Waiting::default();
    let (notify, mut changes) = tokio::sync::mpsc::unbounded_channel();
    // Files imported in place are watched by the main mesh's node alone
    let mut watch = if place.is_main() { watch_external(&node, notify)? } else { Watch::new(notify) };
    let (done, mut remounted) = tokio::sync::mpsc::unbounded_channel();
    let mut remounts = Remounts { dir: place.repo.clone(), pending: HashSet::new(), done };
    // What couldn't be done for something else writing, to try again
    let mut changed_again: Vec<PathBuf> = Vec::new();
    let mut joining = false;
    // What Amino's peers want of what's public but not here, fetched from
    // members to serve them
    let (mesh, mut for_amino) = tokio::sync::mpsc::unbounded_channel();
    if place.is_main() {
        super::amino::fetch_through(mesh);
    }
    let result = loop {
        tokio::select! {
            Some((blocks, done)) = for_amino.recv() => {
                // Busy, it's answered as not had
                if let Ok(id) = node.fetch_blocks(blocks) {
                    waiting.for_amino.insert(id, done);
                }
            },
            event = node.next() => match event {
                Ok(Event::Served { session, message }) => relays.answered(session, message),
                Ok(event) => {
                    // A trim done may be due again sooner than the next tick
                    if matches!(event, Event::Trimmed { .. }) {
                        trickle = trickle.min(later(node.trickle_delay()));
                    }
                    waiting.finished(event).await;
                },
                Err(e) => break Err(e),
            },
            accepted = control.accept() => {
                let Ok((stream, _)) = accepted else {
                    continue;
                };
                let mut join = false;
                answer_patiently(&mut node, place, stream, copies, collecting, alone, &mut join, &mut waiting).await?;
                joining |= join;
                if joining {
                    joining = !join_now(&mut node, &mut alone, place, &listen, &balance)?;
                }
            },
            _ = redial.tick() => {
                let _doing = crate::doing::now("dialing members");
                if !unkept.is_empty() {
                    unkept = keep_machine(&mut node, &unkept);
                }
                unless_busy(node.dial_members(), "dialing members")?;
                unless_busy(node.announce_written(), "noticing members of what's written")?;
            },
            _ = announce.tick() => {
                let _doing = crate::doing::now("tending: what's watched, what's expired, what's changed, and announcing it");
                // What's newly watched, perhaps empty, so nothing's arrived
                if place.is_main() {
                    match watch.add_watched(node.catalog(), None) {
                        // Imported again, for what changed before it was watched
                        Ok(new) => remounts.changed(&node, &new)?,
                        Err(e) => unless_busy(Err(e), "watching what's newly watched")?,
                    }
                }
                // Anything that was busy before, tried again
                if joining {
                    joining = !join_now(&mut node, &mut alone, place, &listen, &balance)?;
                }
                for path in std::mem::take(&mut changed_again) {
                    notice_change(&mut node, &mut remounts, path, &mut changed_again)?;
                }
                unless_busy(node.redrive(), "what's underway")?;
                unless_busy(node.tend(&place.repo), "letting what's expired go, and publishing what's changed")?;
                unless_busy(node.announce(), "announcing")?;
                unless_busy(node.carry_late(), "carrying what was said late")?;
                // What's been added since is copied without waiting out a
                // calm interval
                if node.arrived()? {
                    // Perhaps files imported in place, to watch
                    if place.is_main() {
                        watch.add(&node.catalog().external_files(None)?);
                    }
                    if !node.connected().is_empty() {
                        trickle = tokio::time::Instant::now();
                    }
                }
                git_deltas(&node);
            },
            () = tokio::time::sleep_until(trickle) => {
                let _doing = crate::doing::now("auditing and trimming");
                unless_busy(node.trickle(copies).map(drop), "auditing and trimming")?;
                let paths = node.take_changed();
                if place.is_main() {
                    remounts.changed(&node, &paths)?;
                }
                trickle = later(node.trickle_delay());
            },
            () = tokio::time::sleep_until(collect), if collecting => {
                collect_some(&mut node)?;
                collect = later(if node.still_due() { COLLECT_MORE } else { COLLECT });
            },
            () = tokio::time::sleep_until(lost_scan), if scanning && place.is_main() => {
                let _doing = crate::doing::now("looking for what's lost");
                let mut steps = crate::doing::Steps::new("looking for what's lost, with what's missed");
                walk_missed_holders(&node)?;
                steps.done("walking what keeps and anchors hold");
                unless_busy(forget_gone_kept(&mut node).map(|said| eprint!("{said}")), "forgetting kept files gone")?;
                steps.done("forgetting kept files gone");
                unless_busy(node.scan_lost().map(drop), "looking for what's lost")?;
                steps.done("starting the scan");
                unless_busy(node.ask_what_links().map(drop), "asking what links to what's here")?;
                steps.done("asking what links to what's here");
                lost_scan = later(LOST_SCAN);
            },
            Some(path) = changes.recv() => notice_change(&mut node, &mut remounts, path, &mut changed_again)?,
            accepted = async { relay.as_ref()?.accept().await.ok() }, if relay.is_some() => {
                if let Some((stream, _)) = accepted {
                    relays.open(stream, relayed.clone());
                }
            },
            Some(heard) = relays_heard.recv() => relays.heard(&mut node, heard),
            Some((mount, root)) = remounted.recv() => {
                remounts.finished(&mount, &root);
                // What's new in it may be directories, to watch
                if place.is_main() {
                    unless_busy(watch.add_watched(node.catalog(), Some(&mount.path)).map(drop), "watching what's new")?;
                }
            },
            () = stopped(&mut signals) => break Ok(()),
        }
    };
    persisting.store(true, std::sync::atomic::Ordering::Relaxed);
    std::fs::remove_file(socket(place))?;
    if relay.is_some()
        && let Some(path) = crate::served::relay_socket(&place.repo)
    {
        let _ = std::fs::remove_file(path);
    }
    for path in own.iter().filter_map(|own| crate::served::own_socket(&place.repo, own)) {
        let _ = std::fs::remove_file(path);
    }
    result
}

/// Serve what the config says the node serves itself, the machine's shell
/// and tunnels to its own ports: which it serves.
fn serve_own(place: &Place) -> Result<Vec<&'static str>> {
    // A config unfit to say what's served serves nothing, shells included
    let services = crate::served::services(&place.repo).unwrap_or_else(|e| {
        eprintln!("serving nothing: {e}");
        Vec::new()
    });
    let mut served = Vec::new();
    for own in services.iter().filter_map(crate::config::Service::own) {
        let Some(path) = crate::served::own_socket(&place.repo, own) else {
            eprintln!("no runtime directory: the {own} can't be served");
            continue;
        };
        let kind = if own == crate::machine::TUNNEL { crate::shell::Kind::Tunnel } else { crate::shell::Kind::Shell };
        let shells = crate::shell::Shells::new(kind, crate::runas::Passwd::with_groups(), rustix::process::geteuid().as_raw());
        crate::shell::listen(std::sync::Arc::new(shells), crate::shell::bind(&path)?);
        served.push(own);
    }
    Ok(served)
}

/// Keep the anchors of what this machine serves itself, and the machine
/// anchor naming them (see `crate::machine`): those not yet kept, as the
/// database was busy. Without them each is reached by anchors made for it.
fn keep_machine(node: &mut Node, own: &[&'static str]) -> Vec<&'static str> {
    let Some(key) = crate::keys::from_peer_id(&node.peer_id().to_string()) else {
        eprintln!("this machine's anchor isn't kept: its key isn't an ed25519 key's");
        return Vec::new();
    };
    let mut left = Vec::new();
    for &what in own {
        match crate::machine::keep(node.catalog_mut(), &key, what) {
            Ok(anchor) => eprintln!("serving this machine's {what}, {anchor}"),
            Err(e) if e.is_busy() => left.push(what),
            Err(e) => eprintln!("serving this machine's {what}, but its anchor isn't kept: {e}"),
        }
    }
    left
}

/// Listen where mounts reach anchors other nodes serve, if there's
/// somewhere to: only this user may connect.
fn relay_socket(place: &Place) -> Result<Option<UnixListener>> {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(path) = crate::served::relay_socket(&place.repo) else {
        eprintln!("no runtime directory: anchors other nodes serve can't be reached through this node");
        return Ok(None);
    };
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(Error::Invalid(format!("a node is already serving mounts on {}", path.display())));
        }
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Some(listener))
}

/// What a mount's connection to the relay socket says: it's opened, for an
/// anchor, served by a node as a service; a message; or it's gone.
enum Relayed {
    Opened(u64, Relay),
    Message(u64, Vec<u8>),
    Closed(u64),
}

/// A mount's session with an anchor another node serves.
struct Relay {
    peer: libp2p::PeerId,
    anchor: crate::model::Link,
    service: String,
    /// Where answers are written back to the mount.
    answers: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

/// Mounts' sessions, by number: unique across restarts, so a serving
/// node's sessions from before one aren't taken for new ones.
struct Relays {
    next: std::sync::Arc<std::sync::atomic::AtomicU64>,
    open: HashMap<u64, Relay>,
}

impl Default for Relays {
    fn default() -> Self {
        let start = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |since| u64::try_from(since.as_nanos()).unwrap_or(1));
        Self { next: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(start)), open: HashMap::new() }
    }
}

impl Relays {
    /// Take a mount's connection: this user's only, naming what it's for
    /// on its first line, then 9P2000.L, `Tversion` answered here.
    fn open(&self, stream: tokio::net::UnixStream, relayed: tokio::sync::mpsc::UnboundedSender<Relayed>) {
        let session = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tokio::spawn(async move {
            let me = rustix::process::geteuid().as_raw();
            if stream.peer_cred().map(|cred| cred.uid()).ok() != Some(me) {
                return;
            }
            let (read, mut write) = stream.into_split();
            let mut read = tokio::io::BufReader::new(read);
            let mut first = String::new();
            if read.read_line(&mut first).await.is_err() || first.len() > 512 {
                return;
            }
            let mut words = first.split_whitespace();
            let (Some(Ok(anchor)), Some(service), Some(Ok(peer))) = (words.next().map(str::parse::<crate::model::Link>), words.next(), words.next().map(str::parse::<libp2p::PeerId>)) else {
                return;
            };
            let (answers, mut answered) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
            if relayed.send(Relayed::Opened(session, Relay { peer, anchor, service: service.to_owned(), answers: answers.clone() })).is_err() {
                return;
            }
            tokio::spawn(async move {
                while let Some(answer) = answered.recv().await {
                    if write.write_all(&answer).await.is_err() {
                        return;
                    }
                }
            });
            while let Ok(message) = read_message(&mut read).await {
                match crate::ninep::Tmsg::decode(&message) {
                    Ok((tag, crate::ninep::Tmsg::Version { msize, .. })) => {
                        let version = crate::ninep::Rmsg::Version { msize: msize.min(super::serve::RELAYED), version: crate::ninep::VERSION.to_vec() };
                        if let Ok(answer) = version.encode(tag) {
                            let _ = answers.send(answer);
                        }
                    },
                    _ => {
                        if relayed.send(Relayed::Message(session, message)).is_err() {
                            return;
                        }
                    },
                }
            }
            let _ = relayed.send(Relayed::Closed(session));
        });
    }

    /// What a mount's connection said, sent on to the serving node.
    fn heard(&mut self, node: &mut Node, heard: Relayed) {
        match heard {
            Relayed::Opened(session, relay) => {
                self.open.insert(session, relay);
            },
            Relayed::Message(session, message) => {
                let Some(relay) = self.open.get(&session) else {
                    return;
                };
                // Not connected to the serving node, so there's no way to it
                if node.ask_served(&relay.peer, session, &relay.anchor, &relay.service, message.clone()).is_err() {
                    let _ = relay.answers.send(super::serve::error_for(&message, crate::ninep::client::libc_errno::EHOSTUNREACH));
                }
            },
            Relayed::Closed(session) => {
                if let Some(relay) = self.open.remove(&session) {
                    node.end_served(&relay.peer, session, &relay.anchor, &relay.service);
                }
            },
        }
    }

    /// An answer from a serving node, back to its mount.
    fn answered(&self, session: u64, message: Vec<u8>) {
        if let Some(relay) = self.open.get(&session) {
            let _ = relay.answers.send(message);
        }
    }
}

/// One whole 9P message from a mount, no bigger than what's relayed.
async fn read_message(read: &mut (impl tokio::io::AsyncRead + Unpin)) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt as _;
    let mut size = [0u8; 4];
    read.read_exact(&mut size).await?;
    let len = u32::from_le_bytes(size);
    if !(7..=super::serve::RELAYED).contains(&len) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "9P: a message of a size it can't be"));
    }
    let mut message = vec![0u8; usize::try_from(len).unwrap_or_default()];
    message.get_mut(..4).unwrap_or_default().copy_from_slice(&size);
    read.read_exact(message.get_mut(4..).unwrap_or_default()).await?;
    Ok(message)
}

/// Walk what keeps and anchors hold that was missed, as a guard on
/// what's kept up as claims arrive: saying so, since it's a bug when any is.
fn walk_missed_holders(node: &Node) -> Result<()> {
    match node.catalog().walk_missed_holders() {
        Ok(0) => {},
        Ok(walked) => eprintln!("{walked} keeps and anchors had what they hold walked, having been missed"),
        Err(e) => unless_busy(Err(e.into()), "walking what keeps and anchors hold")?,
    }
    Ok(())
}

/// Collect a sample of what's here, if it's due.
fn collect_some(node: &mut Node) -> Result<()> {
    let _doing = crate::doing::now("collecting");
    match node.collect(false) {
        Ok(report) if report.collected > 0 => eprintln!("collected: {} let go of, {} freed", report.collected, crate::health::bytes(report.freed)),
        Ok(_) => {},
        Err(e) => unless_busy(Err(e), "collecting")?,
    }
    Ok(())
}

/// Files imported in place: watched from now, and looked at once in the
/// background for what changed while the node wasn't running, so it needn't
/// wait.
fn watch_external(node: &Node, notify: tokio::sync::mpsc::UnboundedSender<PathBuf>) -> Result<Watch> {
    let mut watch = Watch::new(notify.clone());
    let files = node.catalog().external_files(None)?;
    // What's watched with `hk watch` is taken up on the first tick, and
    // imported again then, for what's new in it since the node last ran
    watch.add(&files);
    tokio::task::spawn_blocking(move || {
        for file in files.into_iter().filter(ExternalFile::changed) {
            let _ = notify.send(file.path);
        }
    });
    Ok(watch)
}

/// Forget what's recorded as ranges of kept files that are gone, saying
/// how many blocks that was, in a line, if any.
fn forget_gone_kept(node: &mut Node) -> Result<String> {
    let gone = node.forget_gone_kept()?;
    Ok(if gone > 0 { format!("{gone} blocks were ranges of kept files that are gone, to be fetched back\n") } else { String::new() })
}

/// Something changed at a path: forget what was imported from it, if that
/// was, and import again whatever's mounted over it.
fn on_change(node: &mut Node, remounts: &mut Remounts, path: PathBuf) -> Result<()> {
    let files = node.catalog().external_at(&path)?;
    let lost = node.forget_changed(&files)?;
    if lost > 0 {
        eprintln!("{} changed: {lost} blocks imported from it are no longer here", path.display());
    }
    let mut paths = node.take_changed();
    // Something new in a mounted directory
    if files.is_empty() {
        paths.push(path);
    }
    remounts.changed(node, &paths)
}

/// Those on the control socket waiting on fetches, audits and trims, to be
/// answered when they finish.
#[derive(Default)]
struct Waiting {
    /// Fetches clients wait on, each said to be underway till it's done.
    fetching: HashMap<FetchId, (OwnedWriteHalf, crate::doing::Doing)>,
    auditing: HashMap<AuditId, OwnedWriteHalf>,
    trimming: HashMap<TrimId, OwnedWriteHalf>,
    checking: HashMap<super::check::CheckId, OwnedWriteHalf>,
    /// Models asked through members, for jobs here.
    asking: HashMap<super::node::AskId, OwnedWriteHalf>,
    /// Fetches for Amino, of what's public that its peers want.
    for_amino: HashMap<FetchId, tokio::sync::oneshot::Sender<()>>,
}

impl Waiting {
    fn wait(&mut self, waiter: Waiter, write: OwnedWriteHalf) {
        match waiter {
            Waiter::Fetch(id) => drop(self.fetching.insert(id, (write, crate::doing::now("fetching what a client asked for")))),
            Waiter::Audit(id) => drop(self.auditing.insert(id, write)),
            Waiter::Trim(id) => drop(self.trimming.insert(id, write)),
            Waiter::Check(id) => drop(self.checking.insert(id, write)),
            Waiter::Ask(id) => drop(self.asking.insert(id, write)),
        }
    }

    /// Answer whoever was waiting on what's finished, and report it.
    async fn finished(&mut self, event: Event) {
        let (write, out) = match event {
            Event::Audited { id, report } => {
                // The trickle's ticks are worth hearing of only when they do
                // something
                if report.copied > 0 || self.auditing.contains_key(&id) {
                    eprintln!("audited: {} advertised, {} copied, {} short, {} copied again here", report.advertised, report.copied, report.short, report.here);
                }
                (self.auditing.remove(&id), format!("audited {} {} {} {}\n", report.advertised, report.copied, report.short, report.here))
            },
            Event::Trimmed { id, report } => {
                if report.dropped > 0 || report.moved > 0 || report.seconds > 0 || self.trimming.contains_key(&id) {
                    eprintln!("trimmed: {} considered, {} let go of ({} handed off), {} freed, {} held for the public, {} moved to another volume here, {} second copies here let go of", report.considered, report.dropped, report.handed, crate::health::bytes(report.freed), report.public, report.moved, report.seconds);
                }
                (self.trimming.remove(&id), format!("trimmed {} {} {} {} {} {} {}\n", report.considered, report.dropped, report.freed, report.handed, report.public, report.moved, report.seconds))
            },
            Event::Checked { id, known } => (self.checking.remove(&id), checked(&known)),
            Event::Answered { id, answer } => (self.asking.remove(&id), match answer {
                Ok(block) => format!("answer {}\n", multibase::encode(multibase::Base::Base64, block)),
                Err(why) => format!("error: {}\n", why.replace('\n', " ")),
            }),
            Event::Fetched { id, .. } if self.for_amino.contains_key(&id) => {
                if let Some(done) = self.for_amino.remove(&id) {
                    let _ = done.send(());
                }
                return;
            },
            Event::Fetched { id, fetched, missing } => {
                let mut out = format!("fetched {fetched}\n");
                for cid in missing {
                    let _ = writeln!(out, "missing {cid}");
                }
                (self.fetching.remove(&id).map(|(write, _)| write), out)
            },
            event => {
                report(&event);
                return;
            },
        };
        if let Some(mut write) = write {
            // They may have given up
            let _ = write.write_all(out.as_bytes()).await;
        }
    }
}

fn report(event: &Event) {
    match event {
        Event::Listening(addr) => eprintln!("listening on {addr}"),
        Event::Connected(peer) => eprintln!("connected to {peer}"),
        Event::Disconnected(peer, why) => eprintln!("disconnected from {peer}: {why}"),
        Event::Learned(peers) => {
            for peer in peers {
                eprintln!("learned of member {peer}");
            }
        },
        // Members which are offline fail to be dialed all the time, and
        // audits are reported as they finish
        Event::Failed(..) | Event::Audited { .. } | Event::Trimmed { .. } | Event::Checked { .. } | Event::Served { .. } | Event::Answered { .. } => {},
        Event::Fetched { fetched, missing, .. } => eprintln!("fetched {fetched} blocks, {} missing", missing.len()),
        Event::Collected { collected } => eprintln!("collected: {collected} let go of"),
        Event::Skewed { ahead, members, far: true } => {
            eprintln!("this machine's clock is {} from the mesh's, the median of {members} members': set it right, as what's given till a time goes by it", crate::net::clock::shown(ahead.saturating_neg()));
        },
        Event::Skewed { ahead, members, far: false } => eprintln!("this machine's clock is back near the mesh's: {} from the median of {members} members'", crate::net::clock::shown(ahead.saturating_neg())),
    }
}

/// Answer a command as one of the host's users' accounts, signing with
/// its key here, made the first time it asks, then act for the owner
/// again.
fn as_account(node: &mut Node, dir: &Path, uid: u32, command: &str) -> Result<Vec<String>> {
    let home = node.catalog().uid();
    if uid == home {
        return Ok(crate::account::answer_local(node.catalog_mut(), command));
    }
    let key = crate::keys::account_key(dir, uid)?;
    let back = crate::keys::account_key(dir, home)?;
    node.catalog_mut().act_for(uid, key)?;
    let lines = crate::account::answer_local(node.catalog_mut(), command);
    node.catalog_mut().act_for(home, back)?;
    Ok(lines)
}

/// Where the members serving an account's user, by uid, listen for
/// clients, a line per address.
fn clients_at(node: &Node, uid: &str) -> Result<String> {
    use std::fmt::Write as _;
    let Ok(uid) = uid.trim().parse::<u32>() else {
        return Ok(format!("error: not a uid: {uid}\n"));
    };
    let mut out = String::new();
    for (peer, addrs) in node.client_roster(uid)? {
        for addr in addrs {
            let _ = writeln!(out, "{peer}\t{addr}");
        }
    }
    Ok(out)
}

/// What `status` says of a node.
fn status(node: &Node, copies: usize, collecting: bool, alone: bool) -> Result<String> {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "peer\t{}", node.peer_id());
    let name = called(&node.catalog().device_names()?, &node.peer_id());
    if name != "-" {
        let _ = writeln!(out, "name\t{name}");
    }
    if alone {
        let _ = writeln!(out, "mesh\tnone yet, alone");
    }
    if let Some(member) = node.client_of() {
        let _ = writeln!(out, "client of\t{member}");
    }
    let _ = writeln!(out, "connected\t{}", node.connected().len());
    let relayed = node.connected().iter().filter(|peer| node.relayed_only(peer)).count();
    if relayed > 0 {
        let _ = writeln!(out, "through relays\t{relayed}");
    }
    if !node.relays().is_empty() {
        let relays: Vec<String> = node.relays().iter().map(ToString::to_string).collect();
        let _ = writeln!(out, "reachable through\t{}", relays.join(" "));
    }
    if node.relaying() {
        let _ = writeln!(out, "relaying\tfor members");
    }
    if let Some((ahead, members)) = node.clocks().mesh() {
        let _ = writeln!(out, "clock\t{} from the mesh's, the median of {members} members'", crate::net::clock::shown(ahead.saturating_neg()));
    }
    if !node.clients().is_empty() {
        let connected = node.connected().iter().filter(|peer| node.is_client(peer)).count();
        let _ = writeln!(out, "clients\t{} of {} connected", connected, node.clients().len());
    }
    if !node.visitors().is_empty() {
        let _ = writeln!(out, "visitors\t{} of {} connected", node.visiting().len(), node.visitors().len());
    }
    if !node.client_addrs().is_empty() {
        let _ = writeln!(out, "members listening for clients\t{}", node.client_addrs().len());
    }
    let _ = writeln!(out, "blocks\t{}", node.catalog().block_count()?);
    let _ = writeln!(out, "copies\t{copies}");
    let _ = writeln!(out, "trickle\t{:.1}s", node.trickle_interval().as_secs_f64());
    out.push_str(&traffic(node)?);
    let free = node.catalog().offer()?.free;
    let _ = writeln!(out, "free\t{}", free.map_or_else(|| "unknown".to_owned(), crate::health::bytes));
    for filesystem in node.catalog().filesystems()? {
        let fill = filesystem.fill();
        let _ = writeln!(
            out,
            "volumes\t{}: {} of {}, {:.1}% full, space costing {:.3}",
            filesystem.names.join(" "),
            crate::health::bytes(filesystem.stored()),
            crate::health::bytes(filesystem.capacity()),
            fill.share() * 100.0,
            fill.cost(),
        );
    }
    let held = node.catalog().filesystems()?.iter().fold(0u64, |sum, filesystem| sum.saturating_add(filesystem.public()));
    let public = node.catalog().public_fill(node.cooperative())?.map_or_else(String::new, |fill| format!(", {:.1}% of it, space costing {:.3}", fill.share() * 100.0, fill.cost()));
    let _ = writeln!(out, "public\t{} held of a {}% share{public}", crate::health::bytes(held), node.cooperative() * 100.0);
    let _ = writeln!(out, "copy loss\t{}", node.copy_loss());
    let _ = writeln!(out, "node loss\t{:.3}, as members have been out of reach lately", node.node_loss()?);
    let _ = writeln!(out, "ttl\t{}", crate::config::duration_text(node.ttl()));
    let _ = writeln!(out, "collecting\t{}", if collecting { "yes" } else { "no" });
    let _ = writeln!(out, "condemned\t{}", node.condemned().count()?);
    let _ = writeln!(out, "account\t{}", node.catalog().uid());
    let others: Vec<String> = node.accounts().iter().skip(1).map(ToString::to_string).collect();
    if !others.is_empty() {
        let _ = writeln!(out, "serving\t{}", others.join(" "));
    }
    let keeps = node.catalog().claims().map(crate::store::ClaimStore::keeps).transpose()?.map_or(0, |keeps| keeps.len());
    let _ = writeln!(out, "keeps\t{keeps}");
    let _ = writeln!(out, "lost\t{}", node.catalog().lost_and_kept()?.0.len());
    match node.catalog().quota_left()? {
        Some((quota, left)) => {
            let _ = writeln!(out, "used\t{} of {}", crate::health::bytes(quota.saturating_sub(left)), crate::health::bytes(quota));
        },
        None => {
            let _ = writeln!(out, "used\t{}", crate::health::bytes(node.catalog().used()?));
        },
    }
    Ok(out)
}

/// What `status` says of what's been sent and received since the node
/// started: in all, with what a day of it would come to, then for each
/// peer and what carried it, the most sent first.
fn traffic(node: &Node) -> Result<String> {
    use std::fmt::Write as _;
    let mut tallies = node.traffic().tallies();
    tallies.sort_by_key(|(_, _, tally)| std::cmp::Reverse((tally.sent, tally.received)));
    let sent = tallies.iter().fold(0u64, |sum, (_, _, tally)| sum.saturating_add(tally.sent));
    let received = tallies.iter().fold(0u64, |sum, (_, _, tally)| sum.saturating_add(tally.received));
    let secs = node.traffic().since().elapsed().as_secs();
    let now = crate::health::now();
    let mut out = String::new();
    let _ = write!(out, "traffic\tsince started {}: sent {}, received {}", crate::health::ago(now.saturating_sub(i64::try_from(secs).unwrap_or(i64::MAX)), now), crate::health::bytes(sent), crate::health::bytes(received));
    // A day's worth only once there's an hour to go by
    if secs >= 3600 {
        let day = u64::try_from(u128::from(sent).saturating_mul(86_400).checked_div(u128::from(secs)).unwrap_or_default()).unwrap_or(u64::MAX);
        let _ = write!(out, ", {} sent a day at that rate", crate::health::bytes(day));
    }
    out.push('\n');
    let names = node.catalog().device_names()?;
    for (peer, over, tally) in tallies {
        let _ = writeln!(out, "traffic\t{} over {}: sent {}, received {}", shown_peer(&names, &peer), over.name(), crate::health::bytes(tally.sent), crate::health::bytes(tally.received));
    }
    Ok(out)
}

/// A peer as `status` shows it: by what it's called, else its peer ID.
fn shown_peer(names: &[(crate::model::Link, String)], peer: &libp2p::PeerId) -> String {
    let name = called(names, peer);
    if name == "-" { peer.to_string() } else { name }
}

/// What a peer's called, as names that count say, or `-`.
fn called(names: &[(crate::model::Link, String)], peer: &libp2p::PeerId) -> String {
    let key = crate::keys::from_peer_id(&peer.to_string());
    names.iter().find(|(named, _)| Some(named) == key.as_ref()).map_or_else(|| "-".to_owned(), |(_, name)| name.clone())
}

/// What `peers` says: each member, whether it's connected, where it
/// listens, which accounts here its users are, and what it's called; then
/// each client, and what it's called.
fn peers(node: &Node) -> Result<String> {
    let mut out = String::new();
    let connected = node.connected();
    let names = node.catalog().device_names()?;
    // A ticket's list includes whoever it let in
    for (peer, addrs) in node.members().list()?.into_iter().filter(|(peer, _)| *peer != node.peer_id()) {
        let state = match connected.contains(&peer) {
            true if node.relayed_only(&peer) => "connected through a relay",
            true if node.over_quic(&peer) => "connected over QUIC",
            true => "connected",
            false => "-",
        };
        let addrs: Vec<String> = addrs.iter().map(ToString::to_string).collect();
        // Which accounts here its users are, once it's said
        let hosts: Vec<String> = if connected.contains(&peer) { node.hosted_by(&peer)?.iter().map(ToString::to_string).collect() } else { Vec::new() };
        let hosts = if hosts.is_empty() { "-".to_owned() } else { hosts.join(" ") };
        let _ = writeln!(out, "{peer}\t{state}\t{}\t{hosts}\t{}", addrs.join(" "), called(&names, &peer));
    }
    let mut clients: Vec<(&libp2p::PeerId, &u32)> = node.clients().iter().collect();
    clients.sort();
    for (peer, uid) in clients {
        let state = if connected.contains(peer) { "connected" } else { "-" };
        let _ = writeln!(out, "{peer}\t{state}\tclient\t{uid}\t{}", called(&names, peer));
    }
    let visiting = node.visiting();
    let mut visitors: Vec<&libp2p::PeerId> = node.visitors().keys().collect();
    visitors.sort();
    for peer in visitors {
        let state = if visiting.contains(peer) { "connected" } else { "-" };
        let _ = writeln!(out, "{peer}\t{state}\tvisitor\t-");
    }
    Ok(out)
}

/// Answer `copies <asking> <cid>...`: what the node runs with at once, and
/// who holds the blocks once the check's done.
async fn check(node: &mut Node, command: &str, copies: usize, mut write: OwnedWriteHalf) -> Result<Option<(Waiter, OwnedWriteHalf)>> {
    let mut words = command.split_whitespace().skip(1);
    let asking = words.next().and_then(|word| word.parse::<super::check::Asking>().ok());
    let cids: std::result::Result<Vec<crate::model::Link>, _> = words.map(str::parse).collect();
    let said = match (asking, cids) {
        (Some(asking), Ok(cids)) => {
            write.write_all(format!("copies\t{copies}\nown\t{}\n", if node.copies_count() { "yes" } else { "no" }).as_bytes()).await?;
            let keys: Vec<crate::multihash::Multihash> = cids.iter().filter_map(|cid| crate::multihash::Multihash::decode(&cid.multihash().to_bytes()).ok()).collect();
            return Ok(Some((Waiter::Check(node.check(&keys, asking)?), write)));
        },
        (None, _) => format!("error: not sighted, ask or ask-all: {command}\n"),
        (_, Err(_)) => "error: not a list of CIDs\n".to_owned(),
    };
    write.write_all(said.as_bytes()).await?;
    Ok(None)
}

/// Say what came of a command which answers nothing more: `done`, or the
/// error.
fn answered(out: &mut String, result: Result<()>, done: &str) {
    match result {
        Ok(()) => { let _ = writeln!(out, "{done}"); },
        Err(e) => { let _ = writeln!(out, "error: {e}"); },
    }
}

/// What `amino-fetch <dag|blocks> <share|private> <cid>...` asks: the
/// fetch begun, and answered on `write` once it's done, the node going on
/// meanwhile; or why not, with `write` back.
fn amino_fetch_for(words: &str, write: OwnedWriteHalf) -> std::result::Result<(), (OwnedWriteHalf, String)> {
    let mut words = words.split_whitespace();
    let (dag, share) = (words.next() == Some("dag"), words.next() == Some("share"));
    let Ok(roots) = words.map(str::parse).collect::<std::result::Result<Vec<crate::model::Link>, _>>() else {
        return Err((write, "not a list of CIDs".to_owned()));
    };
    let Some(amino) = super::amino::handle() else {
        return Err((write, "this node isn't in Amino: run it with --amino".to_owned()));
    };
    let answer = amino.fetch(roots, dag, share);
    let mut write = write;
    tokio::spawn(async move {
        let mut out = String::new();
        match answer.await {
            Ok(fetched) => {
                let _ = writeln!(out, "fetched {}", fetched.fetched);
                for cid in fetched.missing {
                    let _ = writeln!(out, "missing {cid}");
                }
            },
            Err(_) => out.push_str("error: Amino's swarm stopped\n"),
        }
        let _ = write.write_all(out.as_bytes()).await;
    });
    Ok(())
}

/// What's asked of Amino: of its swarm, or, by a node of the main mesh
/// not in Amino itself, a fetch through a member that is, waited on.
fn amino_command(node: &mut Node, place: &Place, command: &str, write: OwnedWriteHalf) -> std::result::Result<Option<(Waiter, OwnedWriteHalf)>, (OwnedWriteHalf, String)> {
    match command.strip_prefix("amino-fetch ") {
        Some(words) if super::amino::handle().is_none() && place.is_main() => match through_for(node, words) {
            Ok(id) => Ok(Some((Waiter::Fetch(id), write))),
            Err(e) => Err((write, e.to_string())),
        },
        _ => amino_for(command, write).map(|()| None),
    }
}

/// What `amino-fetch` asks of a node not in Amino: a fetch through a
/// member that is.
fn through_for(node: &mut Node, words: &str) -> Result<FetchId> {
    let mut words = words.split_whitespace();
    let (dag, share) = (words.next() == Some("dag"), words.next() == Some("share"));
    let roots = words.map(str::parse).collect::<std::result::Result<Vec<crate::model::Link>, _>>().map_err(|_| Error::Invalid("not a list of CIDs".into()))?;
    node.fetch_through_amino(roots, dag, share)
}

/// What's asked of Amino's swarm: a fetch, or how it is.
fn amino_for(command: &str, write: OwnedWriteHalf) -> std::result::Result<(), (OwnedWriteHalf, String)> {
    match command.strip_prefix("amino-fetch ") {
        Some(words) => amino_fetch_for(words, write),
        None => amino_status_for(command == "amino peers", write),
    }
}

/// What `amino [peers]` asks: how Amino's swarm is, answered on `write`
/// once it says, the node going on meanwhile; or why not, with `write`
/// back.
fn amino_status_for(peers: bool, write: OwnedWriteHalf) -> std::result::Result<(), (OwnedWriteHalf, String)> {
    let Some(amino) = super::amino::handle() else {
        return Err((write, "this node isn't in Amino: run it with --amino".to_owned()));
    };
    let answer = amino.status();
    let mut write = write;
    tokio::spawn(async move {
        let mut out = String::new();
        match answer.await {
            Ok(status) => {
                let _ = writeln!(out, "in Amino as {}", status.peer);
                for addr in &status.listening {
                    let _ = writeln!(out, "listening at {addr}");
                }
                if status.reached.is_empty() {
                    out.push_str("reached nowhere confirmed: no peer dialling back has reached it where it's seen\n");
                }
                for addr in &status.reached {
                    let _ = writeln!(out, "reached at {addr}");
                }
                let _ = writeln!(out, "a {} of the DHT, with {} peers in its routing table", if status.server { "server" } else { "client" }, status.routing);
                let _ = writeln!(out, "providing {}", status.providing);
                let _ = writeln!(out, "connected to {}", status.peers.len());
                let _ = writeln!(out, "asked a router who has a block {} time{}", status.routed, if status.routed == 1 { "" } else { "s" });
                let _ = writeln!(out, "reached {} through a relay, and punched through to {} of them", status.relayed, status.punched);
                if status.private {
                    let _ = writeln!(out, "behind a NAT, as AutoNAT finds, reached through {} relay{}", status.reserved.len(), if status.reserved.len() == 1 { "" } else { "s" });
                }
                if let Some(failed) = &status.failed {
                    let _ = writeln!(out, "last failed dial: {failed}");
                }
                if peers {
                    for (peer, addr, agent) in &status.peers {
                        let _ = writeln!(out, "{peer}\t{}\t{}", addr.as_ref().map_or_else(|| "?".to_owned(), ToString::to_string), agent.as_deref().unwrap_or("?"));
                    }
                }
            },
            Err(_) => out.push_str("error: Amino's swarm stopped\n"),
        }
        let _ = write.write_all(out.as_bytes()).await;
    });
    Ok(())
}

/// What `reach <peer> <addr>...` asks: that a member be reached there.
fn reach_member(node: &mut Node, words: &str) -> Result<()> {
    let mut words = words.split_whitespace();
    let peer: libp2p::PeerId = words.next().unwrap_or_default().parse().map_err(|e| Error::Invalid(format!("not a peer: {e}")))?;
    let addrs = words.map(str::parse).collect::<std::result::Result<Vec<libp2p::Multiaddr>, _>>().map_err(|e| Error::Invalid(format!("not an address: {e}")))?;
    node.reach_member(&peer, &addrs)
}

/// Answer one command on the control socket, or say which fetch it waits
/// on, to be answered when that finishes.
async fn answer(node: &mut Node, place: &Place, stream: tokio::net::UnixStream, copies: usize, collecting: bool, alone: bool, join: &mut bool) -> Result<Option<(Waiter, OwnedWriteHalf)>> {
    let uid = stream.peer_cred()?.uid();
    let me = rustix::process::getuid().as_raw();
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(1), tokio::io::BufReader::new(read).read_line(&mut line))
        .await
        .map_err(|_| Error::Invalid("no command".into()))??;
    let mut out = String::new();
    if let Some(command) = line.trim_end_matches(['\r', '\n']).strip_prefix("as\t") {
        for line in as_account(node, &place.repo, uid, command)? {
            let _ = writeln!(out, "{line}");
        }
        write.write_all(out.as_bytes()).await?;
        return Ok(None);
    }
    if uid != me && uid != 0 && !line.starts_with("fetch ") && !line.starts_with("fetch-blocks ") {
        write.write_all(format!("error: only the repo's owner, uid {me}, may ask that\n").as_bytes()).await?;
        return Ok(None);
    }
    let _doing = crate::doing::now(format!("answering a client's `{}`", line.split_whitespace().next().unwrap_or_default()));
    match line.trim() {
        "peers" => out.push_str(&peers(node)?),
        "status" => out.push_str(&status(node, copies, collecting, alone)?),
        "clocks" => {
            for (peer, offset) in node.clocks().all() {
                let _ = writeln!(out, "{peer}\t{}\t{} round trip", crate::net::clock::shown(offset.ahead), crate::net::clock::shown(i64::try_from(offset.trip).unwrap_or(i64::MAX)).trim_start_matches('+'));
            }
        },
        "scan-lost" => {
            out.push_str(&forget_gone_kept(node)?);
            let _ = writeln!(out, "{}\nscanning", node.scan_lost()?);
        },
        which @ ("listeners" | "client-listeners") => {
            for addr in if which == "listeners" { node.listeners() } else { node.client_listeners() } {
                let _ = writeln!(out, "{addr}");
            }
        },
        "reload" => {
            // Alone, it has a swarm key no member has, so once it's in a
            // mesh, it starts again as that mesh's node
            if alone {
                *join = mesh::swarm_key(&place.dir())?.is_some() || node.members().client_of()?.is_some();
                let _ = writeln!(out, "{}", if *join { "joined" } else { "alone" });
            } else {
                node.reload()?;
                serve_accounts(node, &place.repo)?;
                node.dial_members()?;
            }
        },
        command if command.starts_with("clients-at ") => out.push_str(&clients_at(node, command.trim_start_matches("clients-at "))?),
        command if command == "amino" || command.starts_with("amino ") || command.starts_with("amino-fetch ") => match amino_command(node, place, command, write) {
            Ok(waiter) => return Ok(waiter),
            Err((back, e)) => {
                write = back;
                let _ = writeln!(out, "error: {e}");
            },
        },
        command if command.starts_with("reach ") => answered(&mut out, reach_member(node, command.trim_start_matches("reach ")), "noted"),
        command if command.starts_with("forget ") => {
            let forgotten = command.trim_start_matches("forget ").trim().parse().map_err(|e| Error::Invalid(format!("not a peer: {e}"))).and_then(|peer| node.forget_member(&peer));
            answered(&mut out, forgotten, "forgotten");
        },
        command if command.starts_with("ask-model ") => return Ok(Some((Waiter::Ask(node.ask_model(command.trim_start_matches("ask-model ").as_bytes().to_vec())?), write))),
        command if command.starts_with("fetch-blocks ") => {
            let cids: std::result::Result<Vec<crate::model::Link>, _> = command.trim_start_matches("fetch-blocks ").split_whitespace().map(str::parse).collect();
            match cids {
                Ok(cids) => return Ok(Some((Waiter::Fetch(node.fetch_blocks_for(uid, cids)?), write))),
                Err(_) => {
                    let _ = writeln!(out, "error: not a list of CIDs");
                },
            }
        },
        command if command.starts_with("fetch ") => {
            let cid = command.trim_start_matches("fetch ").trim();
            match cid.parse::<crate::model::Link>() {
                Ok(root) => return Ok(Some((Waiter::Fetch(node.fetch_for(uid, root)?), write))),
                Err(_) => {
                    let _ = writeln!(out, "error: not a CID: {cid}");
                },
            }
        },
        command if command.starts_with("copies ") => return check(node, command, copies, write).await,
        "audit" => return Ok(Some((Waiter::Audit(node.audit(copies)?), write))),
        "trim" => return Ok(Some((Waiter::Trim(node.trim_all(copies)?), write))),
        "collect" => {
            let report = node.collect(true)?;
            let _ = writeln!(out, "collected {} {} {} {}", report.condemned, report.pardoned, report.collected, report.freed);
        },
        command if command.starts_with("audit ") => match command.trim_start_matches("audit ").trim().parse() {
            Ok(copies) => return Ok(Some((Waiter::Audit(node.audit(copies)?), write))),
            Err(_) => {
                let _ = writeln!(out, "error: not a number of copies: {command}");
            },
        },
        other => {
            // Not prefixed with "error: ", which daemons from before fetching
                // didn't, so a newer hk can tell an old daemon by it
                let _ = writeln!(out, "unknown command {other:?}");
        },
    }
    write.write_all(out.as_bytes()).await?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ninep::{MSIZE, NOTAG, Rmsg, Tmsg, VERSION};
    use tokio::io::AsyncReadExt as _;

    async fn answer(stream: &mut tokio::net::UnixStream) -> Rmsg {
        let mut size = [0u8; 4];
        stream.read_exact(&mut size).await.expect("size");
        let mut message = size.to_vec();
        message.resize(usize::try_from(u32::from_le_bytes(size)).expect("size"), 0);
        stream.read_exact(message.get_mut(4..).expect("rest")).await.expect("read");
        Rmsg::decode(&message).expect("decode").1
    }

    #[tokio::test]
    async fn a_mounts_connection_names_its_anchor_then_relays_9p() {
        let relays = Relays::default();
        let (ours, mut theirs) = tokio::net::UnixStream::pair().expect("pair");
        let (relayed, mut heard) = tokio::sync::mpsc::unbounded_channel();
        relays.open(ours, relayed);
        let anchor = crate::claim::anchor().expect("anchor");
        let peer = libp2p::PeerId::random();
        theirs.write_all(format!("{anchor} notes {peer}\n").as_bytes()).await.expect("write");
        let Some(Relayed::Opened(session, relay)) = heard.recv().await else {
            panic!("opened");
        };
        assert_eq!((relay.peer, relay.anchor.clone(), relay.service.as_str()), (peer, anchor, "notes"));

        // The version's agreed here
        theirs.write_all(&Tmsg::Version { msize: MSIZE, version: VERSION.to_vec() }.encode(NOTAG).expect("encode")).await.expect("write");
        assert!(matches!(answer(&mut theirs).await, Rmsg::Version { .. }));
        // The rest's sent on, and answers come back
        let clunk = Tmsg::Clunk { fid: 1 }.encode(4).expect("encode");
        theirs.write_all(&clunk).await.expect("write");
        let Some(Relayed::Message(of, message)) = heard.recv().await else {
            panic!("message");
        };
        assert_eq!((of, message), (session, clunk));
        relay.answers.send(Rmsg::Clunk.encode(4).expect("encode")).expect("send");
        assert_eq!(answer(&mut theirs).await, Rmsg::Clunk);
        drop(theirs);
        assert!(matches!(heard.recv().await, Some(Relayed::Closed(of)) if of == session));
    }

    /// Started while something else writes to the database, as a mount
    /// committing what the one before left, the node waits for it rather
    /// than giving up: giving up, the daemon exited and killed the mount
    /// mid-commit, so every start undid the last one's commit. A new
    /// repo's node makes its mesh's tables as it opens, which needs the
    /// write lock as making a mesh's grants count does.
    #[tokio::test]
    async fn a_node_starting_waits_out_another_writer() {
        let scratch = crate::testutil::Scratch::new("waits-out");
        drop(crate::store::Catalog::open_repo(scratch.path()).expect("repo"));
        let writer = rusqlite::Connection::open(scratch.path().join("blocks.db")).expect("open");
        writer.execute_batch("BEGIN IMMEDIATE").expect("lock");
        let holding = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            writer.execute_batch("COMMIT").expect("commit");
        });
        let started = std::time::Instant::now();
        let opened = open_node_patiently(&Place::main(scratch.path())).await;
        holding.join().expect("writer");
        assert!(opened.is_ok(), "gave up: {:?}", opened.err());
        assert!(started.elapsed() >= Duration::from_secs(2), "it didn't wait for the writer");
    }

    #[tokio::test]
    async fn a_connection_naming_nothing_is_dropped() {
        let relays = Relays::default();
        let (ours, mut theirs) = tokio::net::UnixStream::pair().expect("pair");
        let (relayed, mut heard) = tokio::sync::mpsc::unbounded_channel();
        relays.open(ours, relayed);
        theirs.write_all(b"not an anchor\n").await.expect("write");
        assert!(heard.recv().await.is_none(), "nothing opened, and the connection let go of");
    }
}
