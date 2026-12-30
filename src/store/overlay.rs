//! Overlay mounts: what's written to an anchor through `hk mount`.
//!
//! An anchor being written to keeps only what's changed in a work
//! directory of its own, mirroring the anchor's paths, over what the
//! anchor is: a file or directory there is what's at its path, and a
//! directory there merges with the anchor's. The rest is said by *marks*:
//! a path that's gone, so what the anchor had there no longer shows, or a
//! path that's a block already in the soup, as a rename leaves it, so
//! moving something big copies nothing. A mark of either kind hides what
//! the anchor had at the path, and below it.
//!
//! Importing an overlay rebuilds only the directories over what's changed,
//! the rest keeping the links they had, and imports what's in the work
//! directory in place, like any mount; then sets the anchor, if that's
//! anything new. Directories are built the way the importer always builds
//! them, from their entries, so the anchor's what importing the whole tree
//! as it now is would make.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension as _, params};

use crate::cid::{BaseCid as _, Cid as _, CidRef as _, Cidv1, RAW_CODEC};
use crate::dag::{DagLink, DirLayoutBuilder as _, DirLayoutStrategy as _};
use crate::export::{self, Fetch};
use crate::model::Link;
use crate::unixfs::Meta;

/// What, in a work directory, asks the mount to let go of an anchor's
/// overlay once nothing of it is open or yet to be committed: this, then
/// the anchor.
pub const LET_GO: &str = ".let-go-";
/// A marker in the work directory asking the mount to commit what's
/// written now, whatever its pace, of whatever's whole (`hk fs`, which
/// sees only what's committed). The mount removes it once it has.
pub const COMMIT_NOW: &str = ".commit-now";

/// An overlay's work directory, as `Catalog::overlays` sees it: facts
/// about it, each its own, as `hk overlay ls` lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Overlay {
    /// None for a directory that's no overlay recorded here.
    pub anchor: Option<Link>,
    pub path: PathBuf,
    pub exists: bool,
    pub files: usize,
    pub bytes: u64,
    /// Whether the root anchor, as it is now, names its anchor, through
    /// mount points.
    pub named: bool,
    /// Whether a keep targets its anchor itself, not merely what names it.
    pub kept: bool,
    /// Whether its anchor's moved on from what it's over, as by a set
    /// elsewhere, which the mount brings it into step with.
    pub behind: bool,
    /// Whether the mount's been asked to let go of it.
    pub letting_go: bool,
}

/// How many files are under a directory, and how many bytes they hold.
fn tally(dir: &Path) -> (usize, u64) {
    let (mut files, mut bytes) = (0usize, 0u64);
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        let Ok(meta) = fs::symlink_metadata(&at) else {
            continue;
        };
        if meta.is_dir() {
            pending.extend(fs::read_dir(&at).into_iter().flatten().flatten().map(|entry| entry.path()));
        } else {
            files = files.saturating_add(1);
            bytes = bytes.saturating_add(std::os::unix::fs::MetadataExt::blocks(&meta).saturating_mul(512));
        }
    }
    (files, bytes)
}

/// The rules heeded in an overlay being committed: each with the directory
/// of the anchor its paths are from, farthest first.
type Ruled = Vec<(PathBuf, std::sync::Arc<crate::rules::Rules>)>;

use super::{Catalog, Error, InPlace, Mount, Result, path_bytes, path_from};

/// A mark: gone (None), or a block with the size its link says.
pub type Mark = Option<(Link, u64)>;

/// An anchor's marks, by path within it.
pub type Marks = BTreeMap<PathBuf, Mark>;

/// A directory's entries, by name: blocks, with the sizes their links say.
pub type Entries = BTreeMap<Vec<u8>, (Link, Option<u64>)>;

/// An anchor's value and marks as looked up, with the database's version
/// then, as `data_version` and `total_changes`: see `Catalog::anchor_state`.
pub type AnchorState = ((i64, u64), Option<Link>, std::rc::Rc<Marks>);

/// What's at a path of what an anchor is, as far as it's from the soup:
/// a block, with the size a link to it says, if that's known.
pub type Base = Option<(Link, Option<u64>)>;

/// The mtime a directory's committed with: when its entries last changed.
///
/// If they're other than it had (`was`, and the mtime it said), that's its
/// work directory's, or now where it has none; else it's what it was, since
/// what comes and goes, or the rules skip, moves the work directory's too
/// and isn't worth a version of its own. Only an earlier one than it had
/// is taken then, as that must have been set, as copying a tree with its
/// times does last.
fn dir_time(was: Option<(&BTreeSet<Vec<u8>>, Meta)>, now: &BTreeSet<Vec<u8>>, work: Option<Meta>) -> Meta {
    match was {
        Some((names, meta)) if names == now => work.filter(|work| work.mtime < meta.mtime).unwrap_or(meta),
        _ => work.unwrap_or_else(Meta::now),
    }
}

/// What the anchor had at a path, after marks: walking down from the
/// anchor's value, a mark starting over at the block it names or saying
/// there's nothing there.
pub fn resolve(src: &impl Fetch, root: Option<Link>, rel: &Path, marks: &Marks) -> io::Result<Base> {
    let mut here: Base = root.map(|cid| (cid, None));
    let mut path = PathBuf::new();
    if let Some(mark) = marks.get(&path) {
        here = mark.clone().map(|(cid, size)| (cid, Some(size)));
    }
    for name in rel {
        path.push(name);
        here = match marks.get(&path) {
            Some(mark) => mark.clone().map(|(cid, size)| (cid, Some(size))),
            None => match here {
                Some((dir, _)) if src.is_dir(&dir)? => src.entry(&dir, name.as_bytes())?,
                _ => None,
            },
        };
    }
    Ok(here)
}

/// Whether a block's a directory, without reading a raw one, which can't
/// be.
fn is_dir(src: &impl Fetch, cid: &Link) -> io::Result<bool> {
    if cid.codec() == RAW_CODEC {
        return Ok(false);
    }
    Ok(export::stat(src, cid)?.is_dir())
}

/// The entries of what the anchor had at a directory, after marks, as
/// name to block: its own, less those marked gone, and blocks marked
/// as entries of it.
pub fn base_entries(src: &impl Fetch, root: Option<Link>, rel: &Path, marks: &Marks) -> io::Result<Entries> {
    let mut entries = BTreeMap::new();
    if let Some((dir, _)) = resolve(src, root, rel, marks)?
        && src.is_dir(&dir)?
    {
        for entry in export::list(src, &dir)? {
            entries.insert(entry.name, (entry.cid, entry.size));
        }
    }
    for (path, mark) in marks.range(rel.to_path_buf()..) {
        if !path.starts_with(rel) {
            break;
        }
        if path.parent() != Some(rel) || path == rel {
            continue;
        }
        let Some(name) = path.file_name() else {
            continue;
        };
        match mark {
            Some((cid, size)) => entries.insert(name.as_bytes().to_vec(), (cid.clone(), Some(*size))),
            None => entries.remove(name.as_bytes()),
        };
    }
    Ok(entries)
}

/// How much of a partial file's filled at once: a leaf's worth, as the
/// importer chunks.
pub const CHUNK: u64 = 1 << 20;

/// The most of a committed file that's read to tell it's what the anchor
/// has, to fold it out of the work directory (see `Catalog::fold`).
const FOLD_READ: u64 = 64 << 20;

/// Whether an unchanged file's ranges are these leaves, one after another
/// to its end. A block that's in it again, as the padding of a disc image
/// is thousands of times, has a range only once, so there the file's read,
/// and compared with where its range is.
fn covers(path: &Path, ranges: &[(super::Multihash, u64, u64)], leaves: &[(u64, Link)], size: u64) -> Result<bool> {
    use std::os::unix::fs::FileExt as _;
    let at: HashMap<Vec<u8>, (u64, u64)> = ranges.iter().map(|(block, offset, len)| (block.as_ref().to_bytes(), (*offset, *len))).collect();
    let (mut end, mut again) = (0u64, Vec::new());
    for (offset, leaf) in leaves {
        let Some((first, len)) = at.get(&leaf.multihash().to_bytes()) else {
            return Ok(false);
        };
        if *offset != end {
            return Ok(false);
        }
        if first != offset {
            again.push((*first, *offset, *len));
        }
        end = offset.saturating_add(*len);
    }
    if end != size {
        return Ok(false);
    }
    // Each block's first place is read once, for all the others it's at
    again.sort_unstable();
    let file = fs::File::open(path)?;
    let read = |offset: u64, len: u64| -> Result<Vec<u8>> {
        let mut bytes = vec![0; usize::try_from(len).map_err(|_| Error::Invalid { store: "overlay", reason: "a range too big to read".into() })?];
        file.read_exact_at(&mut bytes, offset)?;
        Ok(bytes)
    };
    let mut known: Option<(u64, Vec<u8>)> = None;
    for (first, offset, len) in again {
        if known.as_ref().is_none_or(|(at, _)| *at != first) {
            known = Some((first, read(first, len)?));
        }
        let again = read(offset, len)?;
        if known.as_ref().is_none_or(|(_, bytes)| again != *bytes) {
            return Ok(false);
        }
    }
    Ok(true)
}
const _: () = assert!(crate::import::CHUNK_SIZE == 1 << 20, "a partial file's chunks are the importer's");

/// A file of an overlay being copied from what the anchor had as it's
/// read and written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partial {
    pub anchor: Link,
    pub path: PathBuf,
    /// What it's copied from.
    pub base: Link,
    /// How much of that's wanted: past it, the file's what's written.
    pub len: u64,
    /// Which chunks are filled, a bit each.
    pub filled: Vec<u8>,
}

impl Partial {
    pub fn new(anchor: Link, path: PathBuf, base: Link, len: u64) -> Self {
        let chunks = usize::try_from(len.div_ceil(CHUNK)).unwrap_or(usize::MAX);
        Self { anchor, path, base, len, filled: vec![0; chunks.div_ceil(8)] }
    }

    const fn chunks(&self) -> u64 {
        self.len.div_ceil(CHUNK)
    }

    pub fn is_filled(&self, chunk: u64) -> bool {
        chunk >= self.chunks() || usize::try_from(chunk / 8).ok().and_then(|byte| self.filled.get(byte)).is_some_and(|byte| byte & (1 << (chunk % 8)) != 0)
    }

    pub fn fill(&mut self, chunk: u64) {
        if let Some(byte) = usize::try_from(chunk / 8).ok().and_then(|byte| self.filled.get_mut(byte)) {
            *byte |= 1 << (chunk % 8);
        }
    }

    /// The chunks a range of bytes is in which aren't filled.
    pub fn unfilled(&self, offset: u64, size: u64) -> impl Iterator<Item = u64> + '_ {
        let end = offset.saturating_add(size).min(self.len);
        (offset / CHUNK..end.div_ceil(CHUNK)).filter(|&chunk| !self.is_filled(chunk))
    }

    /// The first chunk not filled, if any.
    pub fn next_unfilled(&self) -> Option<u64> {
        (0..self.chunks()).find(|&chunk| !self.is_filled(chunk))
    }

    /// Wanting no more of what it's from than `len`, as a truncation.
    pub fn cut(&mut self, len: u64) {
        self.len = self.len.min(len);
    }
}

impl Catalog {
    /// Every overlay file being copied as it's read and written.
    pub fn partials(&self) -> Result<Vec<Partial>> {
        let mut stmt = self.db.conn().prepare_cached("SELECT anchor, path, base, len, filled FROM overlay_partials")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, Vec<u8>>(2)?, row.get::<_, i64>(3)?, row.get::<_, Vec<u8>>(4)?)))?;
        rows.map(|row| {
            let (anchor, path, base, len, filled) = row?;
            let link = |bytes: &[u8]| Link::decode(bytes).map_err(|e| Error::Invalid { store: "router", reason: format!("partial: {e:?}") });
            Ok(Partial { anchor: link(&anchor)?, path: path_from(&path), base: link(&base)?, len: u64::try_from(len).unwrap_or_default(), filled })
        })
        .collect()
    }

    /// Record a partial file as it now is.
    pub fn set_partial(&self, partial: &Partial) -> Result<()> {
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO overlay_partials (anchor, path, base, len, filled) VALUES (?1, ?2, ?3, ?4, ?5)")?
            .execute(params![partial.anchor.to_bytes(), path_bytes(&partial.path), partial.base.to_bytes(), i64::try_from(partial.len).unwrap_or(i64::MAX), partial.filled])?;
        Ok(())
    }

    /// Forget a partial file, as it's filled or gone.
    pub fn remove_partial(&self, anchor: &Link, path: &Path) -> Result<()> {
        self.db.conn()
            .prepare_cached("DELETE FROM overlay_partials WHERE anchor = ?1 AND path = ?2")?
            .execute(params![anchor.to_bytes(), path_bytes(path)])?;
        Ok(())
    }

    /// An anchor's overlay marks.
    pub fn overlay_marks(&self, anchor: &Link) -> Result<Marks> {
        let mut stmt = self.db.conn().prepare_cached("SELECT path, cid, tsize FROM overlay_marks WHERE anchor = ?1")?;
        let rows = stmt.query_map([anchor.to_bytes()], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<Vec<u8>>>(1)?, row.get::<_, i64>(2)?)))?;
        let mut marks = Marks::new();
        for row in rows {
            let (path, cid, tsize) = row?;
            let mark = match cid {
                Some(cid) => Some((
                    Link::decode(&cid).map_err(|e| Error::Invalid { store: "router", reason: format!("overlay mark: {e:?}") })?,
                    u64::try_from(tsize).unwrap_or_default(),
                )),
                None => None,
            };
            marks.insert(path_from(&path), mark);
        }
        Ok(marks)
    }

    /// Mark a path of an anchor gone, or as a block.
    pub fn set_overlay_mark(&self, anchor: &Link, path: &Path, mark: &Mark) -> Result<()> {
        let (cid, tsize) = match mark {
            Some((cid, tsize)) => (Some(cid.to_bytes()), i64::try_from(*tsize).unwrap_or(i64::MAX)),
            None => (None, 0),
        };
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO overlay_marks (anchor, path, cid, tsize) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![anchor.to_bytes(), path_bytes(path), cid, tsize])?;
        Ok(())
    }

    /// Forget the marks at a path of an anchor and below it.
    pub fn clear_overlay_marks(&self, anchor: &Link, under: &Path) -> Result<()> {
        for path in self.overlay_marks(anchor)?.into_keys().filter(|path| path.starts_with(under)) {
            self.db.conn()
                .prepare_cached("DELETE FROM overlay_marks WHERE anchor = ?1 AND path = ?2")?
                .execute(params![anchor.to_bytes(), path_bytes(&path)])?;
        }
        Ok(())
    }

    /// Move the marks at a path of an anchor and below it to another,
    /// as a rename does.
    pub fn move_overlay_marks(&self, anchor: &Link, from: &Path, to: &Path) -> Result<()> {
        let moving: Vec<(PathBuf, Mark)> = self.overlay_marks(anchor)?.into_iter().filter(|(path, _)| path.starts_with(from)).collect();
        self.clear_overlay_marks(anchor, from)?;
        for (path, mark) in moving {
            let rest = path.strip_prefix(from).unwrap_or(&path);
            self.set_overlay_mark(anchor, &to.join(rest), &mark)?;
        }
        Ok(())
    }

    /// What an overlay's work directory and marks were last in step with:
    /// a value, and the sets replacing it replaces. Till that's been noted,
    /// which an overlay from before it was won't have, it's what this device
    /// last said the anchor was, as that's what it committed, or else what the
    /// anchor is.
    pub fn overlay_base(&self, anchor: &Link) -> Result<Option<(Link, Vec<Link>)>> {
        let row: Option<(Vec<u8>, String)> = self.db.conn()
            .prepare_cached("SELECT value, sets FROM overlay_bases WHERE anchor = ?1")?
            .query_row([anchor.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        if let Some((value, sets)) = row {
            let invalid = |e: String| Error::Invalid { store: "router", reason: format!("overlay base of {anchor}: {e}") };
            let value = Link::decode(&value).map_err(|e| invalid(format!("{e:?}")))?;
            let sets = sets.split_whitespace().map(|set| set.parse::<Link>().map_err(|e| invalid(format!("{e:?}")))).collect::<Result<_>>()?;
            return Ok(Some((value, sets)));
        }
        if let (Some(signer), Some(claims)) = (&self.signer, &self.claims) {
            for (set, value, _, _) in self.sets_of(anchor)?.into_iter().rev() {
                if claims.signed_by(&set, &signer.id())? {
                    return Ok(Some((value, vec![set])));
                }
            }
        }
        self.anchor_now(anchor)
    }

    /// Note what an overlay's over, if that's not yet been: it'd only be
    /// worked out again each time.
    pub fn note_overlay_base(&self, anchor: &Link) -> Result<()> {
        let noted = self.db.conn().prepare_cached("SELECT 1 FROM overlay_bases WHERE anchor = ?1")?.exists([anchor.to_bytes()])?;
        if !noted && let Some((value, sets)) = self.overlay_base(anchor)? {
            self.set_overlay_base(anchor, &value, &sets)?;
        }
        Ok(())
    }

    /// What an anchor's shown as now, and the sets saying so.
    fn anchor_now(&self, anchor: &Link) -> Result<Option<(Link, Vec<Link>)>> {
        let sets: Vec<Link> = self.anchor_heads(anchor)?.into_iter().map(|(set, ..)| set).collect();
        Ok(self.anchor_view(anchor)?.map(|view| (view.value, sets)))
    }

    /// What an anchor's shown as now and its overlay marks, looked up
    /// again only once the database has changed: by another connection
    /// (`data_version`) or this one (`total_changes`). A mount asks this for
    /// every path it resolves, and the anchor's heads are an expensive view.
    pub fn anchor_state(&self, anchor: &Link) -> Result<(Option<Link>, std::rc::Rc<Marks>)> {
        let conn = self.db.conn();
        let version = (conn.prepare_cached("PRAGMA data_version")?.query_row([], |row| row.get::<_, i64>(0))?, conn.total_changes());
        let key = anchor.to_bytes();
        if let Some((at, value, marks)) = self.anchor_states.borrow().get(&key)
            && *at == version
        {
            return Ok((value.clone(), std::rc::Rc::clone(marks)));
        }
        let marks = std::rc::Rc::new(self.overlay_marks(anchor)?);
        let value = self.anchor_shown(anchor)?;
        // Working those out may have written, as a merge's view does, which
        // is in them; but what another connection wrote meanwhile may not be,
        // so they're then noted as of before, to be worked out again
        let after = (conn.prepare_cached("PRAGMA data_version")?.query_row([], |row| row.get::<_, i64>(0))?, conn.total_changes());
        let version = if after.0 == version.0 { after } else { version };
        self.anchor_states.borrow_mut().insert(key, (version, value.clone(), std::rc::Rc::clone(&marks)));
        Ok((value, marks))
    }

    /// What an anchor's shown as now, if anything.
    pub fn anchor_shown(&self, anchor: &Link) -> Result<Option<Link>> {
        Ok(self.anchor_view(anchor)?.map(|view| view.value))
    }

    fn set_overlay_base(&self, anchor: &Link, value: &Link, sets: &[Link]) -> Result<()> {
        let sets: Vec<String> = sets.iter().map(ToString::to_string).collect();
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO overlay_bases (anchor, value, sets) VALUES (?1, ?2, ?3)")?
            .execute(params![anchor.to_bytes(), value.to_bytes(), sets.join(" ")])?;
        Ok(())
    }

    /// Note an overlay's in step with what its anchor is now, as when it's
    /// new, with nothing in its work directory.
    pub fn overlay_in_step(&self, anchor: &Link) -> Result<()> {
        if let Some((value, sets)) = self.anchor_now(anchor)? {
            self.set_overlay_base(anchor, &value, &sets)?;
        }
        Ok(())
    }

    /// Whether an anchor's been set to something an overlay isn't in step
    /// with, from elsewhere.
    pub fn overlay_behind(&self, anchor: &Link) -> Result<bool> {
        let now = self.anchor_shown(anchor)?;
        Ok(self.overlay_base(anchor)?.map(|(value, _)| value) != now && now.is_some())
    }

    /// Whether an overlay's anchor has been let go of (`hk anchor rm`): it
    /// was something when the overlay was last in step with it, and is
    /// nothing now.
    pub fn overlay_let_go(&self, anchor: &Link) -> Result<bool> {
        Ok(self.anchor_shown(anchor)?.is_none() && self.overlay_base(anchor)?.is_some())
    }

    /// Forget an overlay whose work directory's gone, its anchor having
    /// been let go of: its mount, what it was over, and its marks.
    pub fn forget_overlay(&self, anchor: &Link) -> Result<()> {
        self.db.atomically(|| {
            self.clear_overlay_marks(anchor, Path::new(""))?;
            self.db.conn().prepare_cached("DELETE FROM overlay_bases WHERE anchor = ?1")?.execute([anchor.to_bytes()])?;
            self.db.conn().prepare_cached("DELETE FROM mounts WHERE anchor = ?1 AND overlay")?.execute([anchor.to_bytes()])?;
            Ok(())
        })
    }

    /// The last of bringing an overlay into step with what its anchor is, its
    /// work directory having gone: nothing it says is so any more.
    pub fn overlay_dropped(&self, anchor: &Link) -> Result<()> {
        self.db.atomically(|| {
            self.clear_overlay_marks(anchor, Path::new(""))?;
            self.overlay_in_step(anchor)
        })
    }

    /// What's in an overlay mount's work directories, and what's there
    /// that isn't one, for seeing what's kept there and why: each recorded
    /// overlay, then each directory in `work` that's none of them.
    pub fn overlays(&self, work: &Path) -> Result<Vec<Overlay>> {
        let mut overlays = Vec::new();
        let mut known = std::collections::HashSet::new();
        let named = self.named_now()?;
        for mount in self.mounts()?.into_iter().filter(|mount| mount.overlay) {
            known.insert(mount.path.clone());
            let (files, bytes) = tally(&mount.path);
            let marker = work.join(format!("{LET_GO}{}", mount.anchor));
            overlays.push(Overlay {
                named: named.contains(&mount.anchor.multihash().to_bytes()),
                kept: self.claims().map_or(Ok(false), |claims| claims.kept(mount.anchor.multihash()))?,
                behind: self.overlay_behind(&mount.anchor)?,
                letting_go: marker.exists(),
                exists: mount.path.exists(),
                anchor: Some(mount.anchor),
                path: mount.path,
                files,
                bytes,
            });
        }
        for entry in fs::read_dir(work).into_iter().flatten().flatten() {
            let path = entry.path();
            if known.contains(&path) || entry.file_name().as_bytes().starts_with(b".") {
                continue;
            }
            let (files, bytes) = tally(&path);
            overlays.push(Overlay { anchor: None, path, exists: true, files, bytes, named: false, kept: false, behind: false, letting_go: false });
        }
        Ok(overlays)
    }

    /// The multihashes of everything the root anchor reaches as it is now,
    /// through what links to what, mount points, and what anchors are now:
    /// so whether an anchor's among them is whether it's named now.
    fn named_now(&self) -> Result<std::collections::HashSet<Vec<u8>>> {
        let Some(root) = self.root_anchor()? else {
            return Ok(std::collections::HashSet::new());
        };
        let conn = self.db.conn();
        let has = |table: &str| conn.prepare_cached("SELECT 1 FROM sqlite_master WHERE name = ?1")?.exists([table]);
        let mut steps = vec!["SELECT r.target FROM refs r JOIN down ON r.source = down.id".to_owned()];
        if has("anchor_values_any")? {
            steps.push("SELECT v.value FROM anchor_values_any v JOIN down ON v.anchor = down.id".to_owned());
        }
        if has("unixfs_links")? {
            steps.push("SELECT l.target FROM unixfs_links l JOIN down ON l.node = down.id".to_owned());
        }
        if has("ipld_links")? {
            steps.push("SELECT l.target FROM ipld_links l JOIN down ON l.block = down.id".to_owned());
        }
        let sql = format!(
            "WITH RECURSIVE down (id) AS (SELECT id FROM multihashes WHERE multihash = ?1 UNION {})
             SELECT m.multihash FROM down JOIN multihashes m ON m.id = down.id",
            steps.join(" UNION "),
        );
        let named = conn.prepare_cached(&sql)?.query_map([root.multihash().to_bytes()], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(named)
    }

    /// Let go of an overlay's work directory, as the mount does once it's
    /// out of step, for when no mount's running: what's in it committed,
    /// as a fork if the anchor's moved on, then kept whole in the shards,
    /// so every version stays whole, and the directory removed. The anchor
    /// is then what it is, as anywhere else, and its work directory's made
    /// again when it's next written to.
    pub fn let_go_overlay(&mut self, mount: &Mount) -> Result<()> {
        self.import_overlay(mount)?;
        self.preserve_in_place(&mount.path, true)?;
        if fs::symlink_metadata(&mount.path).is_ok() {
            fs::remove_dir_all(&mount.path)?;
        }
        self.overlay_dropped(&mount.anchor)
    }

    /// Start a new soup's rules file, at its top, as it's first committed,
    /// if nothing's been written there: no rule's built in, so it's where
    /// they're all seen, and changed.
    fn first_rules(&self, mount: &Mount) -> Result<()> {
        let file = mount.path.join(crate::rules::FILE);
        if self.root_anchor()?.as_ref() == Some(&mount.anchor) && mount.path.is_dir() && fs::symlink_metadata(&file).is_err() {
            fs::write(&file, crate::rules::FIRST)?;
        }
        Ok(())
    }

    /// Import an overlay mount, setting its anchor to what it now is, if
    /// that's anything new, and saying what it is.
    pub fn import_overlay(&mut self, mount: &Mount) -> Result<Link> {
        self.import_overlay_if(mount, &|| true)?.ok_or_else(|| Error::User("the overlay changed as it was imported".into()))
    }

    /// Import an overlay mount as [`Self::import_overlay`] does, but set
    /// its anchor only if `still()` says, once it's imported, that nothing
    /// was written to it meanwhile, so what's set is never a file caught
    /// halfway through being written. Otherwise none.
    pub fn import_overlay_if(&mut self, mount: &Mount, still: &dyn Fn() -> bool) -> Result<Option<Link>> {
        let marks = self.overlay_marks(&mount.anchor)?;
        let now = self.anchor_shown(&mount.anchor)?;
        // It's over what it was last in step with, whatever's been set
        // elsewhere since: what's changed is measured from there
        let base = self.overlay_base(&mount.anchor)?;
        if now.is_none() && base.is_none() {
            self.first_rules(mount)?;
        }
        let root = base.as_ref().map(|(value, _)| value.clone());
        let importer = mount.importer();
        // What's new and the rules skip stays in the work directory alone
        let ruled: Ruled = vec![(PathBuf::new(), std::sync::Arc::new(self.watch_rules()?))];
        let built = self.overlay_node(&importer, Some(&mount.path), Path::new(""), root.clone().map(|cid| (cid, None)), &marks, &ruled)?;
        self.say(&importer.programs)?;
        let value: Link = match built {
            Some(link) => link.cid.into(),
            // Everything's gone: an empty directory
            None => importer.directory.builder().finalize(&mut InPlace::new(self))?.cid.into(),
        };
        if !still() {
            return Ok(None);
        }
        // What's imported is the base from here on, marks and all, so no
        // mark says anything more: one left would hide what it marks once
        // the work copy over it went, as six wiki pages went on 2026-12-06
        self.clear_overlay_marks(&mount.anchor, Path::new(""))?;
        // Nothing's changed here, or only to what it's since become
        if root.as_ref() == Some(&value) {
            return Ok(Some(now.unwrap_or(value)));
        }
        if now.as_ref() == Some(&value) {
            self.overlay_in_step(&mount.anchor)?;
            return Ok(Some(value));
        }
        // What it's over shows what's in conflict beside each name: what's
        // said is without those it left be, and says which it resolved as
        // they were. An overlay over what wasn't shown so, as from before
        // conflicts were, is said as it is
        let (said, wrote) = match &base {
            Some((was, sets)) if !sets.is_empty() => match self.view_of(&mount.anchor, sets) {
                Ok(view) if view.value == *was => self.unshow(&view, &value)?,
                _ => (value, Vec::new()),
            },
            _ => (value, Vec::new()),
        };
        // In place of what it's over: if that's what the anchor is, of that;
        // if not, a fork of what's been set since, which merging resolves
        let prev = match base {
            Some((was, sets)) if now.as_ref() != Some(&was) => sets,
            _ => self.anchor_heads(&mount.anchor)?.into_iter().map(|(set, ..)| set).collect(),
        };
        let set = self.set_anchor_wrote(&mount.anchor, &said, &prev, &wrote)?;
        let shown = self.view_of(&mount.anchor, std::slice::from_ref(&set)).map_or(said, |view| view.value);
        self.set_overlay_base(&mount.anchor, &shown, std::slice::from_ref(&set))?;
        Ok(Some(shown))
    }

    /// What of an overlay's work directory the rules skip and the anchor
    /// doesn't have, by path within it: what's there alone, never
    /// committed, so letting go of the work directory must keep it.
    pub fn overlay_skipped(&self, mount: &Mount) -> Result<Vec<PathBuf>> {
        let value = self.anchor_shown(&mount.anchor)?;
        let ruled: Ruled = vec![(PathBuf::new(), std::sync::Arc::new(self.watch_rules()?))];
        let mut skipped = Vec::new();
        self.skipped_under(&mount.path, Path::new(""), value.as_ref(), &ruled, &mut skipped)?;
        Ok(skipped)
    }

    /// What the rules skip in a directory of a work directory and under
    /// it, as `overlay_node` skips it: only what's new there.
    fn skipped_under(&self, work: &Path, rel: &Path, value: Option<&Link>, ruled: &Ruled, skipped: &mut Vec<PathBuf>) -> Result<()> {
        let at = if rel.as_os_str().is_empty() { work.to_path_buf() } else { work.join(rel) };
        if !fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir()) {
            return Ok(());
        }
        let had: BTreeMap<Vec<u8>, Link> = match value {
            Some(dir) if dir.codec() != RAW_CODEC && matches!(export::stat(self, dir), Ok(export::Kind::Directory(_))) => {
                export::list(self, dir)?.into_iter().map(|entry| (entry.name, entry.cid)).collect()
            },
            _ => BTreeMap::new(),
        };
        let mut ruled = ruled.clone();
        let committed = || had.get(crate::rules::FILE.as_bytes()).and_then(|cid| export::read_at(self, cid, 0, crate::rules::MOST).ok());
        if let Some(text) = fs::read(at.join(crate::rules::FILE)).ok().or_else(committed) {
            ruled.push((rel.to_path_buf(), std::sync::Arc::new(crate::rules::Rules::parse(&String::from_utf8_lossy(&text)).0)));
        }
        for entry in fs::read_dir(&at)? {
            let entry = entry?;
            let name = entry.file_name();
            let child = rel.join(&name);
            let is_dir = entry.file_type()?.is_dir();
            let was = had.get(name.as_bytes());
            if was.is_none() {
                let settings = ruled.iter().fold(crate::rules::Settings::default(), |settings, (from, rules)| {
                    rules.apply(settings, child.strip_prefix(from).unwrap_or(&child), is_dir, None)
                });
                if settings.skipped() {
                    skipped.push(child);
                    continue;
                }
            }
            if is_dir {
                self.skipped_under(work, &child, was, &ruled, skipped)?;
            }
        }
        Ok(())
    }

    /// What of an overlay's work directory may be folded into the soup
    /// (see [`Self::fold`]), by path within it: each file and symlink, and
    /// each directory after what's in it.
    pub fn foldable(mount: &Mount) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let mut pending = vec![(PathBuf::new(), false)];
        while let Some((rel, listed)) = pending.pop() {
            let at = mount.path.join(&rel);
            let is_dir = fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir());
            if listed || !is_dir {
                if !rel.as_os_str().is_empty() {
                    paths.push(rel);
                }
                continue;
            }
            let names: Vec<_> = fs::read_dir(&at).into_iter().flatten().flatten().map(|entry| entry.file_name()).collect();
            pending.push((rel.clone(), true));
            pending.extend(names.into_iter().map(|name| (rel.join(name), false)));
        }
        paths
    }

    /// Fold what's at a path of an overlay's work directory into the soup,
    /// if it's just what the anchor's committed `value` has there: a file
    /// moved into the shards as it is, or copied out if it's too small to
    /// keep whole, and gone from the work directory; a symlink gone, and an
    /// empty directory. The mount shows them from the anchor's value then,
    /// so the work directory holds only what's yet to be committed, and
    /// what the rules skip. Says whether it was folded. The directory it's
    /// in is still shown as last changed when it was.
    pub fn fold(&mut self, mount: &Mount, value: &Link, rel: &Path) -> Result<bool> {
        let path = mount.path.join(rel);
        let over = path.parent().and_then(|dir| Some((dir, fs::symlink_metadata(dir).ok()?.modified().ok()?)));
        let folded = self.folded(mount, value, rel, &path)?;
        if folded && let Some((dir, at)) = over {
            fs::File::open(dir)?.set_times(fs::FileTimes::new().set_modified(at))?;
        }
        Ok(folded)
    }

    /// As `fold`, of what's at `path`.
    fn folded(&mut self, mount: &Mount, value: &Link, rel: &Path, path: &Path) -> Result<bool> {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(false);
        };
        let base = resolve(&*self, Some(value.clone()), rel, &Marks::new())?;
        if meta.is_file() {
            // One whose ranges don't say so is read, if that's soon done,
            // as the mount's changes wait meanwhile; one bigger stays
            // as it'd be imported, with its mode and mtime
            let mut importer = mount.importer();
            let same = match &base {
                Some((cid, Some(_))) => match self.unchanged_in_place(path, &meta, &base, importer.preserve)? {
                    Some(link) => Link::from(link.cid) == *cid,
                    None => meta.len() <= FOLD_READ && self.cut_as(&mut importer, path, cid)?,
                },
                _ => false,
            };
            if !same {
                return Ok(false);
            }
            self.preserve_in_place(path, true)?;
            // Moved into the shards, or copied out and still here
            match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => return Ok(true),
            }
        }
        let Some((cid, _)) = base else {
            return Ok(false);
        };
        let same = if meta.is_symlink() {
            export::stat(&*self, &cid)? == export::Kind::Symlink(fs::read_link(path)?.as_os_str().as_bytes().to_vec())
        } else {
            meta.is_dir() && is_dir(&*self, &cid)? && fs::read_dir(path)?.next().is_none()
        };
        if !same {
            return Ok(false);
        }
        if meta.is_dir() { fs::remove_dir(path)? } else { fs::remove_file(path)? }
        Ok(true)
    }

    /// Whether a file, read, is what's at `cid`, cut as that was: by the
    /// program its `hk.chunker` names, or by size.
    fn cut_as(&self, importer: &mut crate::import::Importer, path: &Path, cid: &Link) -> Result<bool> {
        importer.programs.chunker = match self.cut_by(cid)? {
            Some(program) => crate::fs::chunker_named(self, &program.to_string())?,
            None => None,
        };
        let link = importer.add_path_by(path, &mut crate::dag::NullSink, &mut |_, _| {}, &crate::rules::Settings::default())?;
        Ok(link.is_some_and(|link| Link::from(link.cid) == *cid))
    }

    /// What a value becomes with marks over it, and no work directory:
    /// each marked path gone, or the block it names put there, making
    /// directories as needed, and the directories over them built again,
    /// the rest keeping the links they had. Nothing else is read, so
    /// whatever's under what's gone isn't. Every name's kept, dotfiles too.
    /// An empty directory if nothing's left.
    pub fn edit_value(&mut self, root: Option<Link>, marks: &Marks) -> Result<Link> {
        let importer = crate::import::Importer { hidden: true, ..crate::import::Importer::default() };
        Ok(match self.overlay_node(&importer, None, Path::new(""), root.map(|cid| (cid, None)), marks, &Vec::new())? {
            Some(link) => link.cid.into(),
            None => importer.directory.builder().finalize(&mut InPlace::new(self))?.cid.into(),
        })
    }

    /// What a file in a work directory is, if it's what the anchor had at
    /// its path, as [`Self::imported_in_place`] has it. None if it must be
    /// read, as a file that's new or changed must. Its mode and mtime, if
    /// they're to be said, are as the file has them now, its root said
    /// again with them if they've changed, as `chmod` and `touch` change
    /// them.
    fn unchanged_in_place(&mut self, path: &Path, meta: &fs::Metadata, base: &Base, preserve: bool) -> Result<Option<DagLink>> {
        let Some((cid, Some(tsize))) = base else {
            return Ok(None);
        };
        // Many files unchanged let others write between them, as many read do
        self.breathe()?;
        if !self.imported_in_place(path, meta, cid)? {
            return Ok(None);
        }
        let want = if preserve { Meta::of_file(meta) } else { Meta::default() };
        let link = self.stamped(cid, *tsize, meta.len(), want)?;
        // Said again with a new mode or mtime, it was still cut as it was
        if Link::from(link.cid.clone()) != *cid && let Some(program) = self.cut_by(cid)? {
            self.set_attr(&link.cid.clone().into(), crate::claim::Attr::CHUNKER, Some(crate::claim::Value::Link(program)))?;
        }
        self.note_imported(path, meta.len(), &link)?;
        Ok(Some(link))
    }

    /// What a file, or anything else not a directory, in a work directory
    /// is: read, unless it's what the anchor had there, and cut by the
    /// chunker the rules name, or if they name none, by the one that cut
    /// what the anchor had there.
    fn overlay_file(&mut self, importer: &crate::import::Importer, path: &Path, meta: &fs::Metadata, base: &Base, mut settings: crate::rules::Settings) -> Result<Option<DagLink>> {
        if meta.is_file() && let Some(link) = self.unchanged_in_place(path, meta, base, importer.preserve)? {
            return Ok(Some(link));
        }
        if settings.chunker.is_none() && let Some((cid, _)) = base {
            settings.chunker = self.cut_by(cid)?.map(|program| program.to_string().into());
        }
        let link = importer.add_path_by(path, &mut InPlace::new(self), &mut |_, _| {}, &settings)?;
        if meta.is_file() && let Some(link) = &link {
            self.note_imported(path, meta.len(), link)?;
        }
        Ok(link)
    }

    /// Note what an unchanged file in a work directory is, if it would have
    /// to be read again to be told so.
    fn note_imported(&self, path: &Path, size: u64, link: &DagLink) -> Result<()> {
        let (Some(offsets), Ok(path)) = (&self.offsets, fs::canonicalize(path)) else {
            return Ok(());
        };
        let here: Vec<_> = offsets.external_at(&path)?.into_iter().filter(|file| !file.changed()).collect();
        // Two blobs at one path can't both be what's there now
        if let [file] = here.as_slice() {
            offsets.note_root(file.blob.as_ref(), size, link.cid.multihash())?;
        }
        Ok(())
    }

    /// Whether a file in a work directory is what's at `cid`: unchanged
    /// since it was imported in place, as its fingerprint says, as a blob
    /// noted as `cid`, or whose ranges are, in order, its leaves, and cover
    /// it. Only where it has a block again, and isn't noted, is it read. Its mode and mtime aren't asked after.
    pub fn imported_in_place(&self, path: &Path, meta: &fs::Metadata, cid: &Link) -> Result<bool> {
        let (Some(offsets), Ok(path)) = (&self.offsets, fs::canonicalize(path)) else {
            return Ok(false);
        };
        // A raw leaf's the whole file, and isn't read to be told so
        let leaves = if cid.codec() == RAW_CODEC {
            vec![(0, cid.clone())]
        } else {
            match export::leaves(self, cid) {
                Ok(leaves) => leaves,
                Err(_) => return Ok(false),
            }
        };
        for file in offsets.external_at(&path)? {
            if file.changed() {
                continue;
            }
            if offsets.is_rooted(file.blob.as_ref(), cid.multihash())? {
                return Ok(true);
            }
            let ranges = offsets.ranges_in_order(file.blob.as_ref())?;
            if covers(&path, &ranges, &leaves, meta.len())? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A file's root, by its CID and tsize, said again with a mode and
    /// mtime, if it doesn't say those already: a raw leaf under a node of
    /// its own, or the node it is with them in place of what it had.
    fn stamped(&mut self, cid: &Link, tsize: u64, size: u64, meta: Meta) -> Result<DagLink> {
        let kept = || DagLink { cid: Cidv1::from(cid.clone()), tsize, filesize: size };
        if cid.codec() == RAW_CODEC {
            if meta.is_none() {
                return Ok(kept());
            }
            return Ok(crate::dag::file_node(&[kept()], meta, &mut InPlace::new(self))?);
        }
        let bytes = self.fetch(cid)?;
        let node = crate::pb::PbNode::decode(&bytes).map_err(|e| Error::Invalid { store: "overlay", reason: format!("{cid}: {e}") })?;
        let mut data = crate::unixfs::DataBuf::decode(node.data.unwrap_or_default()).map_err(|e| Error::Invalid { store: "overlay", reason: format!("{cid}: {e}") })?;
        if data.meta == meta {
            return Ok(kept());
        }
        data.meta = meta;
        let data = data.encode();
        let block = crate::block::Block::hash(
            crate::cid::Cidv1Spec::new(crate::cid::DAG_PB_CODEC, crate::multihash::MultihashFunc::Sha2_256),
            crate::pb::PbNode { links: node.links.clone(), data: Some(&data) }.encode().into_boxed_slice(),
        );
        let below = tsize.saturating_sub(crate::dag::len64(&bytes));
        Ok(DagLink::emit(block, below, size, &mut InPlace::new(self))?)
    }

    /// What's at a path of an overlay now, built over what the anchor had
    /// there, or nothing: of its work directory, if it has one. What's new
    /// in the work directory that the rules heeded say to skip is left
    /// out; what the anchor had stays, whatever they say.
    fn overlay_node(&mut self, importer: &crate::import::Importer, work: Option<&Path>, rel: &Path, base: Base, marks: &Marks, ruled: &Ruled) -> Result<Option<DagLink>> {
        let base = marks.get(rel).map_or(base, |mark| mark.clone().map(|(cid, size)| (cid, Some(size))));
        // Joining nothing would add a slash, which a file anchor's work
        // file isn't under
        let work_at = work.map(|work| if rel.as_os_str().is_empty() { work.to_path_buf() } else { work.join(rel) });
        let meta = match work_at.as_ref().map(fs::symlink_metadata) {
            Some(Ok(meta)) => Some(meta),
            None => None,
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => None,
            Some(Err(e)) => return Err(e.into()),
        };
        let work_here = work_at.unwrap_or_default();
        let marked_below = marks.range(rel.to_path_buf()..).take_while(|(path, _)| path.starts_with(rel)).any(|(path, _)| path != rel);
        match meta {
            Some(meta) if !meta.is_dir() => {
                let settings = ruled.iter().fold(crate::rules::Settings::default(), |settings, (from, rules)| rules.apply(settings, rel.strip_prefix(from).unwrap_or(rel), false, None));
                self.overlay_file(importer, &work_here, &meta, &base, settings)
            },
            None if !marked_below => Ok(base.map(|(cid, size)| DagLink { cid: Cidv1::from(cid), tsize: size.unwrap_or_default(), filesize: 0 })),
            _ => {
                // A directory, of what's in the work directory over what
                // the anchor had, less what's gone
                let mut entries: BTreeMap<Vec<u8>, Base> = BTreeMap::new();
                let was = match &base {
                    Some((dir, _)) if dir.codec() != RAW_CODEC => match export::stat(&*self, dir)? {
                        export::Kind::Directory(meta) => {
                            for entry in export::list(&*self, dir)? {
                                entries.insert(entry.name, Some((entry.cid, entry.size)));
                            }
                            Some((entries.keys().cloned().collect::<BTreeSet<_>>(), Meta { mode: None, ..meta }))
                        },
                        _ => None,
                    },
                    _ => None,
                };
                for (path, _) in marks.range(rel.to_path_buf()..).take_while(|(path, _)| path.starts_with(rel)) {
                    if path.parent() == Some(rel) && path != rel
                        && let Some(name) = path.file_name()
                    {
                        entries.entry(name.as_bytes().to_vec()).or_insert(None);
                    }
                }
                if meta.is_some() {
                    for entry in fs::read_dir(&work_here)? {
                        entries.entry(entry?.file_name().as_bytes().to_vec()).or_insert(None);
                    }
                }
                // This directory's own rules, as written or as it was
                let mut ruled = ruled.clone();
                if !ruled.is_empty() {
                    let file = crate::rules::FILE.as_bytes();
                    let committed = || match entries.get(file) {
                        Some(Some((cid, _))) => export::read_at(&*self, cid, 0, crate::rules::MOST).ok(),
                        _ => None,
                    };
                    if let Some(text) = fs::read(work_here.join(crate::rules::FILE)).ok().or_else(committed) {
                        let (here, errors) = crate::rules::Rules::parse(&String::from_utf8_lossy(&text));
                        for e in errors {
                            eprintln!("{} in {}: {e}", crate::rules::FILE, rel.display());
                        }
                        ruled.push((rel.to_path_buf(), std::sync::Arc::new(here)));
                    }
                }
                let mut dir = importer.directory.builder();
                let mut names = BTreeSet::new();
                for (name, base) in entries {
                    if !importer.hidden && name.starts_with(b".") {
                        continue;
                    }
                    let child = rel.join(std::ffi::OsStr::from_bytes(&name));
                    // Only what's in the work directory, not a mark, which
                    // would go from what's shown if it were left out
                    if base.is_none() && !ruled.is_empty() && !marks.contains_key(&child)
                        && let Ok(meta) = fs::symlink_metadata(work_here.join(std::ffi::OsStr::from_bytes(&name)))
                    {
                        let settings = ruled.iter().fold(crate::rules::Settings::default(), |settings, (from, rules)| {
                            rules.apply(settings, child.strip_prefix(from).unwrap_or(&child), meta.is_dir(), None)
                        });
                        if settings.skipped() {
                            continue;
                        }
                    }
                    if let Some(link) = self.overlay_node(importer, work, &child, base, marks, &ruled)? {
                        names.insert(name.clone());
                        dir.add_link(name, link, &mut InPlace::new(self))?;
                    }
                }
                dir.set_meta(dir_time(was.as_ref().map(|(names, meta)| (names, *meta)), &names, meta.as_ref().map(Meta::of_dir)));
                Ok(Some(dir.finalize(&mut InPlace::new(self))?))
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cid::AnyCid;
    use crate::import::Importer;
    use crate::testutil::Scratch;

    fn importer() -> Importer {
        Importer { hidden: true, preserve: true, ..Importer::default() }
    }

    fn add(catalog: &mut Catalog, path: &Path) -> Link {
        AnyCid::V1(importer().add_path(path, catalog, &mut |_, _| {}).expect("import").expect("root").cid)
    }

    fn write(path: &Path, data: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, data).expect("write");
    }

    /// A directory and all under it given the same mtime, so trees written
    /// at different times import alike, now that mtimes are kept.
    fn stamp(dir: &Path) {
        let at = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(1_700_000_000)).expect("time");
        for entry in walkdir(dir) {
            fs::File::open(&entry).expect("open").set_times(fs::FileTimes::new().set_modified(at)).expect("times");
        }
    }

    /// `to` and all under it given the mtimes their namesakes by `from` have.
    fn times_as(from: &Path, to: &Path) {
        for entry in walkdir(to) {
            let at = fs::metadata(from.join(entry.strip_prefix(to).expect("under"))).expect("meta").modified().expect("mtime");
            fs::File::open(&entry).expect("open").set_times(fs::FileTimes::new().set_modified(at)).expect("times");
        }
    }

    /// A directory and all the files and directories under it.
    fn walkdir(dir: &Path) -> Vec<PathBuf> {
        let mut paths = vec![dir.to_path_buf()];
        for entry in fs::read_dir(dir).expect("list").flatten() {
            let path = entry.path();
            if path.is_dir() { paths.extend(walkdir(&path)) } else { paths.push(path) }
        }
        paths
    }

    /// The names at the top of a directory, sorted.
    fn names(catalog: &Catalog, dir: &Link) -> Vec<String> {
        let mut names: Vec<String> = export::list(catalog, dir).expect("list").into_iter().map(|entry| String::from_utf8_lossy(&entry.name).into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn work_directories_are_looked_over_and_let_go_of() {
        let scratch = Scratch::new("overlay-audit");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let work = scratch.path().join("work");
        let overlay_of = |catalog: &mut Catalog, name: &str| {
            let anchor = catalog.new_anchor().expect("anchor");
            let mount = Mount { anchor, path: work.join(name), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
            catalog.mount(&mount).expect("mount");
            write(&mount.path.join("file"), &format!("written to {name}"));
            catalog.import_overlay(&mount).expect("commit");
            mount
        };
        let (named, stray) = (overlay_of(&mut catalog, "named"), overlay_of(&mut catalog, "stray"));
        // A mount point in what the root is now names the one; the other's
        // named only by what the root was
        let tree = |catalog: &mut Catalog, mounting: &Link| -> Link {
            let point = crate::dag::symlink_node(format!("/anchors/{mounting}").as_bytes(), catalog).expect("point");
            let mut dir = crate::dag::DynamicDirectory::default().builder();
            dir.add_link(b"mounted".to_vec(), point, catalog).expect("link");
            dir.finalize(catalog).expect("dir").cid.into()
        };
        let root = catalog.root_anchor().expect("root").expect("a root");
        let was = tree(&mut catalog, &stray.anchor);
        catalog.set_anchor(&root, &was).expect("set");
        let now = tree(&mut catalog, &named.anchor);
        catalog.set_anchor(&root, &now).expect("set");
        write(&work.join("unknown/x"), "what no overlay is");
        write(&work.join(format!("{LET_GO}nothing")), "");

        let overlays = catalog.overlays(&work).expect("overlays");
        let find = |path: &Path| overlays.iter().find(|overlay| overlay.path == path).cloned().expect("listed");
        let (seen_named, seen_stray, unknown) = (find(&named.path), find(&stray.path), find(&work.join("unknown")));
        assert!(seen_named.named && !seen_stray.named);
        assert!(!seen_stray.kept && seen_stray.exists && seen_stray.files == 1);
        assert_eq!((unknown.anchor, unknown.files), (None, 1), "no overlay, and a marker's no directory of one");
        assert_eq!(overlays.len(), 3);

        // Let go of, it's what it was, read from where it's kept now
        let value = catalog.anchor_value(&stray.anchor).expect("value").expect("set");
        catalog.let_go_overlay(&stray).expect("let go");
        assert!(!stray.path.exists());
        assert_eq!(catalog.anchor_value(&stray.anchor).expect("value"), Some(value.clone()));
        let file = export::list(&catalog, &value).expect("list").into_iter().next().expect("file");
        assert_eq!(export::read_at(&catalog, &file.cid, 0, 100).expect("read"), b"written to stray");
        assert!(!catalog.overlays(&work).expect("overlays").iter().any(|overlay| overlay.path == stray.path && overlay.exists));
    }

    #[test]
    fn whats_new_and_skipped_stays_in_the_work_directory_alone() {
        let scratch = Scratch::new("overlay-skip");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        // What it had, a download under way among it, from before it was skipped
        let before = scratch.path().join("before");
        write(&before.join("had.part"), "committed before");
        write(&before.join(".souprules"), "*.log skip\nkeep.log include\n");
        crate::store::tests::root_with_chunkers(&mut catalog, &scratch.path().join("top"), crate::rules::FIRST);
        let root = add(&mut catalog, &before);
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &root).expect("set");
        let work = scratch.path().join("work");
        let mount = Mount { anchor, path: work.clone(), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        catalog.mount(&mount).expect("mount");

        write(&work.join("film.mkv.part"), "half a film");
        write(&work.join("run.log"), "the anchor's own rules skip this");
        write(&work.join("keep.log"), "but not this");
        write(&work.join("note"), "a note");
        let first = catalog.import_overlay(&mount).expect("import");
        assert_eq!(names(&catalog, &first), [".souprules", "had.part", "keep.log", "note"]);
        assert!(work.join("film.mkv.part").exists(), "still where it was written");

        // Done and renamed, it's committed
        fs::rename(work.join("film.mkv.part"), work.join("film.mkv")).expect("rename");
        let second = catalog.import_overlay(&mount).expect("import");
        assert_eq!(names(&catalog, &second), [".souprules", "film.mkv", "had.part", "keep.log", "note"]);
    }

    #[test]
    fn what_s_saved_through_the_mount_is_cut_as_the_rules_say() {
        use crate::store::tests::{has_leaf, root_with_chunkers};
        let scratch = Scratch::new("overlay-chunker");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        root_with_chunkers(&mut catalog, &scratch.path().join("top"), "*.tar chunker=tar\n");
        let before = scratch.path().join("before");
        write(&before.join("note"), "a note");
        let anchor = catalog.new_anchor().expect("anchor");
        let root = add(&mut catalog, &before);
        catalog.set_anchor(&anchor, &root).expect("set");
        let work = scratch.path().join("work");
        let mount = Mount { anchor, path: work.clone(), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        catalog.mount(&mount).expect("mount");

        let member: Vec<u8> = (0..100_000_u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
        fs::create_dir_all(&work).expect("mkdir");
        fs::write(work.join("a.tar"), crate::view::tar::tests::tar(&[("member", b'0', &member, "")])).expect("write");
        let value = catalog.import_overlay(&mount).expect("import");
        let file = export::list(&catalog, &value).expect("list").into_iter().find(|entry| entry.name == b"a.tar").expect("a.tar").cid;
        let leaf: Link = Importer::default().add_file(member.as_slice(), &mut crate::dag::NullSink).expect("import").cid.into();
        assert!(has_leaf(&catalog, &file, &leaf), "the tar's member is a leaf of its own");
        assert!(catalog.attrs_of(file.multihash()).expect("attrs").contains_key(crate::claim::Attr::CHUNKER));

        // Saved again with no rule naming a chunker, it's cut as it was
        root_with_chunkers(&mut catalog, &scratch.path().join("top"), "");
        fs::write(work.join("a.tar"), crate::view::tar::tests::tar(&[("member", b'0', &member, ""), ("more", b'0', b"more", "")])).expect("write");
        let value = catalog.import_overlay(&mount).expect("import");
        let file = export::list(&catalog, &value).expect("list").into_iter().find(|entry| entry.name == b"a.tar").expect("a.tar").cid;
        assert!(has_leaf(&catalog, &file, &leaf), "the member is still a leaf of its own");
        assert!(catalog.attrs_of(file.multihash()).expect("attrs").contains_key(crate::claim::Attr::CHUNKER));
    }

    #[test]
    fn a_file_is_told_the_same_as_one_cut_by_a_program_by_cutting_it_so() {
        use crate::store::tests::root_with_chunkers;
        let scratch = Scratch::new("overlay-cut-as");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        root_with_chunkers(&mut catalog, &scratch.path().join("top"), "");
        let member: Vec<u8> = (0..100_000_u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
        let path = scratch.path().join("a.tar");
        fs::write(&path, crate::view::tar::tests::tar(&[("member", b'0', &member, "")])).expect("write");
        let program = crate::fs::chunker_named(&catalog, "tar").expect("chunker").expect("in the soup");
        let cutting = Importer { programs: crate::import::Programs::cutting(program), ..Importer::default() };
        let cut: Link = cutting.add_path(&path, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid.into();
        let by_size: Link = Importer::default().add_path(&path, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid.into();
        assert_ne!(cut, by_size);
        catalog.say(&cutting.programs).expect("say");
        assert!(catalog.cut_as(&mut Importer::default(), &path, &cut).expect("cut"), "cut as it was, it's the same");
        assert!(catalog.cut_as(&mut Importer::default(), &path, &by_size).expect("cut"), "and so by size");
        fs::write(&path, "changed").expect("write");
        assert!(!catalog.cut_as(&mut Importer::default(), &path, &cut).expect("cut"));
    }

    #[test]
    fn a_new_soup_s_first_commit_starts_its_rules_file_and_no_other_does() {
        let scratch = Scratch::new("overlay-first-rules");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let root = catalog.root_anchor().expect("root").expect("a root");
        let mount = |anchor: &Link, path: PathBuf| Mount { anchor: anchor.clone(), path, chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        let top = mount(&root, scratch.path().join("top"));
        write(&top.path.join("note"), "a note");
        let value = catalog.import_overlay(&top).expect("import");
        let rules = export::list(&catalog, &value).expect("list").into_iter().find(|entry| entry.name == crate::rules::FILE.as_bytes()).expect("a rules file");
        assert_eq!(export::read_at(&catalog, &rules.cid, 0, 1 << 16).expect("read"), crate::rules::FIRST.as_bytes());

        // Nor does any other anchor have one
        let other = catalog.new_anchor().expect("anchor");
        let other = mount(&other, scratch.path().join("other"));
        write(&other.path.join("note"), "a note");
        let value = catalog.import_overlay(&other).expect("import");
        assert_eq!(names(&catalog, &value), ["note"]);
    }

    #[test]
    fn an_overlay_is_what_importing_the_tree_as_it_now_is_makes() {
        let scratch = Scratch::new("overlay");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        // What the anchor was
        let before = scratch.path().join("before");
        for (path, data) in [("keep", "kept"), ("change", "old"), ("gone", "bye"), ("dir/a", "a"), ("dir/sub/b", "b"), ("big/x", "x"), ("big/y", "y")] {
            write(&before.join(path), data);
        }
        stamp(&before);
        let root = add(&mut catalog, &before);
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &root).expect("set");
        let mount = Mount { anchor: anchor.clone(), path: scratch.path().join("work"), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        catalog.mount(&mount).expect("mount");
        // Nothing changed is what it was
        assert_eq!(catalog.import_overlay(&mount).expect("import"), root);

        // Changed: a file rewritten, one added deep in a new directory, one
        // gone, a directory moved, and a directory replaced by a file
        write(&mount.path.join("change"), "new");
        write(&mount.path.join("dir/new/c"), "c");
        catalog.set_overlay_mark(&anchor, Path::new("gone"), &None).expect("mark");
        let marks = catalog.overlay_marks(&anchor).expect("marks");
        let big = resolve(&catalog, Some(root), Path::new("big"), &marks).expect("resolve").expect("big");
        catalog.set_overlay_mark(&anchor, Path::new("moved"), &Some((big.0.clone(), big.1.expect("size")))).expect("mark");
        catalog.set_overlay_mark(&anchor, Path::new("big"), &None).expect("mark");
        write(&mount.path.join("dir/sub"), "a file now");
        catalog.set_overlay_mark(&anchor, Path::new("dir/sub"), &None).expect("mark");
        stamp(&mount.path);
        let value = catalog.import_overlay(&mount).expect("import");

        let after = scratch.path().join("after");
        for (path, data) in [("keep", "kept"), ("change", "new"), ("dir/a", "a"), ("dir/new/c", "c"), ("dir/sub", "a file now"), ("moved/x", "x"), ("moved/y", "y")] {
            write(&after.join(path), data);
        }
        stamp(&after);
        assert_eq!(value, add(&mut catalog, &after));
        assert_eq!(catalog.anchor_value(&anchor).expect("value"), Some(value.clone()));
        assert_eq!(catalog.remount(&mount).expect("remount"), value, "again, the same");

        // What the mount would show, from the soup alone: what's imported,
        // its marks taken in with it
        let marks = catalog.overlay_marks(&anchor).expect("marks");
        assert!(marks.is_empty());
        let names = |rel: &str| base_entries(&catalog, Some(value.clone()), Path::new(rel), &marks).expect("entries").into_keys().map(|name| String::from_utf8(name).expect("utf-8")).collect::<Vec<_>>();
        assert_eq!(names(""), ["change", "dir", "keep", "moved"]);
        assert_eq!(names("moved"), ["x", "y"]);

        // Marks move with what's renamed
        catalog.set_overlay_mark(&anchor, Path::new("moved"), &Some((big.0, big.1.expect("size")))).expect("mark");
        catalog.move_overlay_marks(&anchor, Path::new("moved"), Path::new("again")).expect("move");
        let marks = catalog.overlay_marks(&anchor).expect("marks");
        assert!(marks.contains_key(Path::new("again")) && !marks.contains_key(Path::new("moved")));
        catalog.clear_overlay_marks(&anchor, Path::new("")).expect("clear");
        assert!(catalog.overlay_marks(&anchor).expect("marks").is_empty());
    }

    /// A file in a work directory, unchanged since it was committed, isn't
    /// read again: what the anchor had there is what it is. Its
    /// fingerprint says so, and the blob it was imported as being, range
    /// by range, what the anchor had. So bytes changed under a fingerprint
    /// put back go unseen, which is how this tells it wasn't read.
    #[test]
    fn whats_committed_and_unchanged_isnt_read_again() {
        let scratch = Scratch::new("overlay-unchanged");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let anchor = catalog.new_anchor().expect("anchor");
        let mount = Mount { anchor, path: scratch.path().join("work"), chunk_size: 1024, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        catalog.mount(&mount).expect("mount");
        // Many leaves, none the same, and one
        let leaves = |seed: char| -> String {
            (0..1000u32).fold(String::new(), |mut all, i| {
                std::fmt::Write::write_fmt(&mut all, format_args!("{seed}{i:04}")).expect("write");
                all
            })
        };
        let (big, small) = (mount.path.join("dir/big"), mount.path.join("small"));
        write(&big, &leaves('a'));
        write(&small, "one leaf");
        let first = catalog.import_overlay(&mount).expect("commit");

        // Written over in place, the same size, with its time put back
        let unseen = |path: &Path, data: &str| {
            let was = fs::metadata(path).expect("meta").modified().expect("mtime");
            let file = fs::OpenOptions::new().write(true).open(path).expect("open");
            std::io::Write::write_all(&mut &file, data.as_bytes()).expect("write");
            file.set_times(fs::FileTimes::new().set_modified(was)).expect("times");
        };
        unseen(&big, &leaves('b'));
        unseen(&small, "two leaf");
        assert_eq!(catalog.import_overlay(&mount).expect("commit"), first, "neither read");

        // Seen to have changed, each is read
        let touch = |path: &Path| {
            let later = fs::metadata(path).expect("meta").modified().expect("mtime") + std::time::Duration::from_secs(1);
            fs::File::open(path).expect("open").set_times(fs::FileTimes::new().set_modified(later)).expect("times");
        };
        touch(&big);
        touch(&small);
        let second = catalog.import_overlay(&mount).expect("commit");
        let expected = scratch.path().join("expected");
        write(&expected.join("dir/big"), &leaves('b'));
        write(&expected.join("small"), "two leaf");
        times_as(&mount.path, &expected);
        let importer = Importer { chunk_size: 1024, hidden: true, preserve: true, ..Importer::default() };
        assert_eq!(second, AnyCid::V1(importer.add_path(&expected, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid));

        // Imported but never set, as when it's written to meanwhile, what
        // it was imported as isn't what the anchor had: it's read again
        write(&small, "red leaf");
        assert_eq!(catalog.import_overlay_if(&mount, &|| false).expect("import"), None);
        write(&expected.join("small"), "red leaf");
        times_as(&mount.path, &expected);
        let third = catalog.import_overlay(&mount).expect("commit");
        assert_eq!(third, AnyCid::V1(importer.add_path(&expected, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid));
    }

    /// A file with blocks in it again, as a disc image has, isn't read again
    /// either, but for where they are; and isn't taken for one with the
    /// same blocks in other places.
    #[test]
    fn a_file_with_a_block_again_is_known_as_unchanged() {
        let scratch = Scratch::new("overlay-again");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let block = |letter: &str| letter.repeat(1024);
        let of = |letters: &str| letters.chars().map(|letter| block(&letter.to_string())).collect::<String>() + "end";
        let importer = Importer { chunk_size: 1024, hidden: true, ..Importer::default() };
        let mut cids = Vec::new();
        for (name, letters) in [("image", "xyxxzy"), ("other", "xyxyzy"), ("short", "xyz")] {
            let path = scratch.path().join(name);
            write(&path, &of(letters));
            cids.push(Link::from(importer.add_path(&path, &mut InPlace::new(&mut catalog), &mut |_, _| {}).expect("import").expect("root").cid));
        }
        let path = scratch.path().join("image");
        let is = |catalog: &Catalog, cid: &Link| catalog.imported_in_place(&path, &fs::symlink_metadata(&path).expect("meta"), cid).expect("asked");
        assert!(is(&catalog, &cids[0]), "itself");
        assert!(!is(&catalog, &cids[1]), "the same blocks, as many, elsewhere");
        assert!(!is(&catalog, &cids[2]), "fewer of them");

        // What's there only once isn't read: the `z`, written over unseen
        let was = fs::metadata(&path).expect("meta").modified().expect("mtime");
        fs::write(&path, of("xyxxwy")).expect("write");
        fs::File::open(&path).expect("open").set_times(fs::FileTimes::new().set_modified(was)).expect("times");
        assert!(is(&catalog, &cids[0]), "it was read");
    }

    /// Once a file with a block again has been committed, not even where
    /// those are is read again, as most of a disc image is; till it changes,
    /// when what it was is forgotten.
    #[test]
    fn a_file_with_a_block_again_is_read_once() {
        let scratch = Scratch::new("overlay-once");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        let anchor = catalog.new_anchor().expect("anchor");
        let mount = Mount { anchor, path: scratch.path().join("work"), chunk_size: 1024, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        catalog.mount(&mount).expect("mount");
        let of = |letters: &str| letters.chars().map(|letter| letter.to_string().repeat(1024)).collect::<String>();
        let path = mount.path.join("image");
        write(&path, &of("xyxx"));
        write(&mount.path.join("plain"), &of("abcd"));
        let unseen = |letters: &str| {
            let was = fs::metadata(&path).expect("meta").modified().expect("mtime");
            let file = fs::OpenOptions::new().write(true).open(&path).expect("open");
            std::io::Write::write_all(&mut &file, of(letters).as_bytes()).expect("write");
            file.set_times(fs::FileTimes::new().set_modified(was)).expect("times");
        };
        let noted = |catalog: &Catalog| catalog.db.conn().query_row("SELECT count(*) FROM external_roots", [], |row| row.get::<_, i64>(0)).expect("count");
        let first = catalog.import_overlay(&mount).expect("commit");
        assert_eq!(noted(&catalog), 1, "the one whose ranges don't say");
        unseen("xyzx");
        assert_eq!(catalog.import_overlay(&mount).expect("commit"), first, "read as it was committed");

        // A repo from before they were noted reads it once, then notes it
        unseen("xyxx");
        catalog.db.conn().execute("DELETE FROM external_roots", []).expect("delete");
        assert_eq!(catalog.import_overlay(&mount).expect("commit"), first);
        assert_eq!(noted(&catalog), 1, "noted once read");
        unseen("xyzx");
        assert_eq!(catalog.import_overlay(&mount).expect("commit"), first, "read again");

        // Seen to have changed, it's read, and what it was is forgotten
        let later = fs::metadata(&path).expect("meta").modified().expect("mtime") + std::time::Duration::from_secs(1);
        fs::File::open(&path).expect("open").set_times(fs::FileTimes::new().set_modified(later)).expect("times");
        let second = catalog.import_overlay(&mount).expect("commit");
        assert_ne!(second, first);
        for file in catalog.external_files(None).expect("files").iter().filter(|file| file.changed()) {
            catalog.offsets.as_ref().expect("offsets").forget_external(file).expect("forget");
        }
        assert_eq!(noted(&catalog), 1, "only what it is now");
    }

    /// What's written to an overlay all at once is committed as it's
    /// imported, letting others write between its files, as a big import
    /// does; the anchor's set once it's all in.
    #[test]
    fn a_lot_written_at_once_lets_others_write_as_its_committed() {
        let scratch = Scratch::new("overlay-breathing");
        let repo = scratch.path().join("repo");
        let mut catalog = Catalog::open_repo(&repo).expect("catalog");
        let other = Catalog::open_repo(&repo).expect("other");
        let anchor = catalog.new_anchor().expect("anchor");
        let mount = Mount { anchor: anchor.clone(), path: scratch.path().join("work"), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        catalog.mount(&mount).expect("mount");
        for n in 0..4u8 {
            write(&mount.path.join(format!("small{n}")), &format!("small {n}"));
            std::fs::write(mount.path.join(format!("big{n}")), vec![n; 2_000_000]).expect("write");
        }
        let first: crate::block::Block = crate::block::Block::hash(crate::cid::Cidv1Spec::default(), b"small 0".as_slice().into());
        let seen = std::cell::Cell::new(false);
        let value = catalog
            .remount_if_every(std::time::Duration::ZERO, &mount, &|| {
                // Before the anchor's set, what's imported is there for others
                seen.set(crate::store::BlockIndex::has(&other, first.cid().multihash()).expect("has"));
                true
            })
            .expect("import")
            .expect("set");
        assert!(seen.get(), "committed as it went");
        assert_eq!(other.anchor_value(&anchor).expect("value"), Some(value));
    }

    #[test]
    fn an_anchor_can_be_a_file() {
        let scratch = Scratch::new("overlay-file");
        let mut catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
        write(&scratch.path().join("before"), "before");
        let root = add(&mut catalog, &scratch.path().join("before"));
        let anchor = catalog.new_anchor().expect("anchor");
        catalog.set_anchor(&anchor, &root).expect("set");
        let mount = Mount { anchor, path: scratch.path().join("work"), chunk_size: crate::import::CHUNK_SIZE, width: crate::dag::FILE_WIDTH, hidden: true, overlay: true };
        assert_eq!(catalog.import_overlay(&mount).expect("import"), root);
        write(&mount.path, "after");
        write(&scratch.path().join("after"), "after");
        // The same mtime, now that it's kept, though written in two seconds
        let at = fs::metadata(scratch.path().join("after")).expect("meta").modified().expect("mtime");
        fs::File::open(&mount.path).expect("open").set_times(fs::FileTimes::new().set_modified(at)).expect("times");
        assert_eq!(catalog.import_overlay(&mount).expect("import"), add(&mut catalog, &scratch.path().join("after")));
    }
}
