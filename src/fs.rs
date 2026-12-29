//! Paths of the soup as `hk mount` shows them, from outside the mount:
//! what's at one, and changing what an anchor names there (`hk fs`).
//!
//! A path is one under a running mount, wherever it's mounted, or else
//! one of the soup itself: a name the root anchor has, or
//! `anchors/<anchor>/…`. It's followed through mount points, so what's
//! at it is found in the anchor whose directory names it, as the mount
//! would write it there.
//!
//! A change is one set of that anchor, its directories built again only
//! along the paths changed, as an overlay's are (see
//! `Catalog::edit_value`): removing a directory reads nothing under it,
//! however big. What it held is collected only once nothing keeps or
//! references it, as for anything let go of. The mount follows the set as
//! it follows any made elsewhere, merging it with what it's yet to commit.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};

use crate::cid::{BaseCid as _, CidRef as _};
use crate::export::{self, Fetch as _, Kind};
use crate::model::Link;
use crate::store::overlay::Marks;
use crate::store::{BlockIndex as _, Catalog, Error, Result};
use crate::view::{Inside, Lens, Node};
use crate::view::through::{Source, Viewed};

mod viewed;
pub use viewed::{CHUNKERS, EXTRACTORS, InView, JOBS, VIEWS, chunker_named, extractor_named, in_view, job_named, view_named, views, views_linked};

fn user(what: impl Into<String>) -> Error {
    Error::User(what.into())
}

/// Where holokeep is mounted, from the kernel's list of this process's
/// mounts: FUSE mounts whose source is `holokeep`.
pub fn mount_points() -> Vec<PathBuf> {
    let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    info.lines()
        .filter_map(|line| {
            let (mine, theirs) = line.split_once(" - ")?;
            let mut theirs = theirs.split(' ');
            let (kind, source) = (theirs.next()?, theirs.next()?);
            (kind.starts_with("fuse") && source == "holokeep").then(|| unescape(mine.split(' ').nth(4).unwrap_or_default()))
        })
        .collect()
}

/// A path as mountinfo writes it, with octal escapes for spaces and such.
fn unescape(field: &str) -> PathBuf {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let octal = bytes.get(i.saturating_add(1)..i.saturating_add(4)).and_then(|digits| std::str::from_utf8(digits).ok()).and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let (b'\\', Some(value)) = (byte, octal) {
            out.push(value);
            i = i.saturating_add(4);
        } else {
            out.push(byte);
            i = i.saturating_add(1);
        }
    }
    PathBuf::from(OsStr::from_bytes(&out))
}

/// The soup's path for a path given.
///
/// One beginning with a CID, or with `/ipfs/` and a CID, as `ipfs` takes
/// one, is what's under `cid/`; under a running mount, what's below it;
/// otherwise, the path as given, of the soup itself.
pub fn soup_path(given: &Path) -> PathBuf {
    if let Some(under) = under_cid(given) {
        return under;
    }
    let absolute = std::path::absolute(given).unwrap_or_else(|_| given.to_path_buf());
    below(&mount_points(), &absolute).unwrap_or_else(|| given.to_path_buf())
}

/// A path beginning with a CID, or `/ipfs/` and a CID, as one under `cid/`.
fn under_cid(given: &Path) -> Option<PathBuf> {
    let mut names = given.components();
    let first = match names.next()? {
        Component::RootDir if names.next()? == Component::Normal(OsStr::new("ipfs")) => names.next()?,
        Component::RootDir => return None,
        first => first,
    };
    let Component::Normal(cid) = first else {
        return None;
    };
    cid.to_str()?.split('@').next()?.parse::<Link>().ok()?;
    Some(Path::new("cid").join(cid).join(names.as_path()))
}

/// What's below the deepest of these mounts an absolute path is in, once
/// its `..`s are taken off, if it's in one.
fn below(mounts: &[PathBuf], absolute: &Path) -> Option<PathBuf> {
    let absolute = lexical(absolute);
    mounts.iter()
        .filter_map(|mount| absolute.strip_prefix(mount).ok().map(|rest| (mount.as_os_str().len(), rest)))
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, rest)| rest.to_path_buf())
}

/// A path with each `..` taking off the name before it, and each `.`
/// gone: read by the names it says, as Plan 9 reads one, not by where a
/// link along it leads. That's how the mount takes `..` from a mount
/// point too: back the way it was reached. A `..` with no name before
/// it is kept, but the top's own is the top.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut names = 0usize;
    for component in path.components() {
        match component {
            Component::CurDir => {},
            Component::ParentDir if names > 0 => {
                out.pop();
                names = names.saturating_sub(1);
            },
            Component::ParentDir if out.has_root() => {},
            Component::Normal(_) => {
                out.push(component);
                names = names.saturating_add(1);
            },
            other => out.push(other),
        }
    }
    out
}

/// What's at a path of the soup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    /// The anchor whose value has it, and where in that value: nowhere,
    /// if it's what the anchor is.
    pub anchor: Link,
    pub rel: PathBuf,
    /// What's there, and the size the directory naming it says, if that's
    /// anything. None if the anchor's nothing yet.
    pub at: Option<Link>,
    pub size: Option<u64>,
}

/// The anchor a mount point names, if a block's one: a symlink to
/// `/anchors/<anchor>`, and nothing under it.
pub fn mount_point(catalog: &Catalog, cid: &Link) -> Result<Option<Link>> {
    let Kind::Symlink(target) = export::stat(catalog, cid)? else {
        return Ok(None);
    };
    Ok(target.strip_prefix(b"/anchors/")
        .and_then(|rest| std::str::from_utf8(rest).ok())
        .and_then(|rest| rest.parse::<Link>().ok())
        .filter(crate::claim::is_anchor))
}

/// What a block's a view of, and the view's name, if it's a symlink that's
/// one (see `view::linked`).
pub fn view_at(catalog: &Catalog, cid: &Link) -> Result<Option<(Link, String)>> {
    let Kind::Symlink(target) = export::stat(catalog, cid)? else {
        return Ok(None);
    };
    Ok(crate::view::linked(&target).map(|(of, views)| (of, String::from_utf8_lossy(&views.join(&b'@')).into_owned())))
}

/// What's at a path of the soup, which needn't be of an anchor: one
/// under `cid/` or `tags/` is of none until it's through a mount point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The anchor whose value has it, and where in that value, if any
    pub anchor: Option<Link>,
    pub rel: PathBuf,
    /// What's there, and the size the directory naming it says, if that's
    /// anything. None if the anchor's nothing yet.
    pub at: Option<Link>,
    pub size: Option<u64>,
}

/// Find what's at a path of the soup, following mount points.
pub fn locate(catalog: &Catalog, path: &Path) -> Result<Located> {
    let found = find(catalog, path)?;
    let anchor = found.anchor.ok_or_else(|| user(format!("{}: not of an anchor, so nothing to change", path.display())))?;
    Ok(Located { anchor, rel: found.rel, at: found.at, size: found.size })
}

/// A CID, or an anchor if `anchor`, as a name under `cid/` or `anchors/`
/// gives it: in full, or by its short name, as the mount takes it. None
/// if it's neither, or the end of more than one.
fn named_or_short(catalog: &Catalog, name: &[u8], anchor: bool) -> Result<Option<Link>> {
    let Ok(text) = std::str::from_utf8(name) else {
        return Ok(None);
    };
    let wanted = |cid: &Link| !anchor || crate::claim::is_anchor(cid);
    if let Ok(cid) = text.parse::<Link>() {
        return Ok(Some(cid).filter(wanted));
    }
    let mut found = catalog.by_short(text)?;
    found.retain(wanted);
    Ok(match found.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    })
}

/// The names along a path of the soup, its `..`s taken off.
fn names_of(path: &Path) -> Result<Vec<Vec<u8>>> {
    let mut names = Vec::new();
    for component in lexical(path).components() {
        match component {
            Component::Normal(name) => names.push(name.as_bytes().to_vec()),
            Component::RootDir | Component::CurDir => {},
            Component::ParentDir | Component::Prefix(_) => return Err(user(format!("{}: `..` goes above the soup's top", path.display()))),
        }
    }
    Ok(names)
}

/// Find what's at any path of the soup, following mount points: one of an
/// anchor, or one under `cid/<cid>` or `tags/<tag>/<name or CID>`.
pub fn find(catalog: &Catalog, path: &Path) -> Result<Found> {
    let names = names_of(path)?;
    let (mut anchor, mut node, rest) = match names.first().map(Vec::as_slice) {
        Some(b"anchors") => {
            let name = names.get(1).ok_or_else(|| user("anchors/ itself isn't of an anchor: name one"))?;
            let anchor = named_or_short(catalog, name, true)?.ok_or_else(|| user(format!("{}: not an anchor, nor the end of one known here", String::from_utf8_lossy(name))))?;
            (Some(anchor.clone()), catalog.anchor_value(&anchor)?, names.get(2..).unwrap_or_default())
        },
        Some(b"machines") => {
            let name = names.get(1).ok_or_else(|| user("machines/ itself isn't of an anchor: name a machine"))?;
            let name = String::from_utf8_lossy(name);
            let key = crate::machine::named(catalog, &name)?.ok_or_else(|| user(format!("{name}: no machine of that name or peer ID")))?;
            let anchor = crate::machine::anchor(&key, "")?;
            (Some(anchor.clone()), catalog.anchor_value(&anchor)?, names.get(2..).unwrap_or_default())
        },
        Some(b"cid") => {
            let name = names.get(1).ok_or_else(|| user("cid/ itself is nothing: name a CID under it"))?;
            let cid = named_or_short(catalog, name, false)?.ok_or_else(|| user(format!("{}: not a CID, nor the end of one known here", String::from_utf8_lossy(name))))?;
            (None, Some(cid), names.get(2..).unwrap_or_default())
        },
        Some(b"tags") => {
            let (Some(tag), Some(name)) = (names.get(1), names.get(2)) else {
                return Err(user(format!("{}: name a tag, or a query of tags, and what's under it", path.display())));
            };
            let tag = String::from_utf8_lossy(tag);
            let members = crate::tags::members(catalog, &tag)?;
            let cid = crate::tags::entry(catalog, &members, &crate::tags::hints(catalog, &tag)?, name)?.ok_or_else(|| user(format!("{}: not there", path.display())))?;
            (None, Some(cid), names.get(3..).unwrap_or_default())
        },
        _ => {
            let root = catalog.root_anchor()?.ok_or_else(|| user("this account has no root anchor yet"))?;
            (Some(root.clone()), catalog.anchor_value(&root)?, names.as_slice())
        },
    };
    let mut rel = PathBuf::new();
    for (i, name) in rest.iter().enumerate() {
        let dir = node.ok_or_else(|| user(format!("{}: not there", path.display())))?;
        let entry = export::list(catalog, &dir)
            .map_err(|e| user(format!("{}: {e}", path.display())))?
            .into_iter()
            .find(|entry| entry.name == *name)
            .ok_or_else(|| user(format!("{}: not there", path.display())))?;
        rel.push(OsStr::from_bytes(name));
        if i.saturating_add(1) == rest.len() {
            return Ok(Found { anchor, rel, at: Some(entry.cid), size: entry.size });
        }
        match mount_point(catalog, &entry.cid)? {
            Some(mounted) => {
                node = catalog.anchor_value(&mounted)?;
                anchor = Some(mounted);
                rel = PathBuf::new();
            },
            None => node = Some(entry.cid),
        }
    }
    Ok(Found { anchor, rel, at: node, size: None })
}

/// What a version of an anchor has at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Was {
    /// Something, and the size the directory naming it says, if any.
    There(Link, Option<u64>),
    /// Nothing.
    Absent,
    /// Who knows: the version isn't here to read.
    NotHere,
}

/// How a set changed what's at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Changed,
    Removed,
    /// Its version isn't here to say.
    Unknown,
}

impl Change {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Changed => "changed",
            Self::Removed => "removed",
            Self::Unknown => "not here",
        }
    }
}

/// A set of an anchor that changed what's at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub set: Link,
    /// When, by the setter's clock, in seconds since the epoch.
    pub at: u64,
    /// The keys that signed it.
    pub by: Vec<Link>,
    pub change: Change,
    pub was: Was,
    /// Whether it's a head: what the anchor is, or among what's merged.
    pub head: bool,
}

/// What's at a path in a value of an anchor, reading only what's here.
fn was_at(catalog: &Catalog, value: &Link, rel: &Path) -> Was {
    let here = |cid: &Link| cid.hashcode() == crate::block::IDENTITY || catalog.has(cid.multihash()).unwrap_or(false);
    let (mut node, mut size) = (value.clone(), None);
    for name in rel.components() {
        if !here(&node) {
            return Was::NotHere;
        }
        // What isn't a directory has nothing under it
        let Some(entry) = export::list(catalog, &node).ok().and_then(|entries| entries.into_iter().find(|entry| entry.name == name.as_os_str().as_bytes())) else {
            return Was::Absent;
        };
        (node, size) = (entry.cid, entry.size);
    }
    Was::There(node, size)
}

/// The anchor whose history a path's is, and where in its value: that
/// of the anchor a mount point names, for one; else of the anchor naming
/// it, as `locate` finds, or, gone, that of its directory.
pub fn logged(catalog: &Catalog, path: &Path) -> Result<(Link, PathBuf)> {
    let mounted = |located: &Located| -> Result<Option<Link>> { located.at.as_ref().map_or(Ok(None), |at| mount_point(catalog, at)) };
    match locate(catalog, path) {
        Ok(located) => Ok(match mounted(&located)? {
            Some(anchor) => (anchor, PathBuf::new()),
            None => (located.anchor, located.rel),
        }),
        Err(gone) => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return Err(gone);
            };
            let Ok(dir) = locate(catalog, parent) else {
                return Err(gone);
            };
            Ok(match mounted(&dir)? {
                Some(anchor) => (anchor, PathBuf::from(name)),
                None => (dir.anchor, dir.rel.join(name)),
            })
        },
    }
}

/// The history of what's at a path of an anchor: each set of it, oldest
/// first, that changed what's there from what it came after.
///
/// A set
/// that names what it replaces (`prev`) came after those, one taking
/// either side of a fork changing nothing, and one with nothing before
/// it, after nothing; one of an older build, after the set before it.
/// A version not here is listed, as it can't be compared.
pub fn log(catalog: &Catalog, anchor: &Link, rel: &Path) -> Result<Vec<Version>> {
    let claims = catalog.claims().ok_or(Error::NoClaims)?;
    let heads: std::collections::HashSet<Vec<u8>> = catalog.anchor_heads(anchor)?.into_iter().map(|(set, ..)| set.to_bytes()).collect();
    let sets = catalog.sets_of(anchor)?;
    // What each had there, first, as a set may be listed before what it
    // replaced, by a clock behind
    let mut by_value: std::collections::HashMap<Vec<u8>, Was> = std::collections::HashMap::new();
    let mut seen: std::collections::HashMap<Vec<u8>, Was> = std::collections::HashMap::new();
    let mut wases = Vec::with_capacity(sets.len());
    for (set, value, ..) in &sets {
        let was = by_value.entry(value.to_bytes()).or_insert_with(|| was_at(catalog, value, rel)).clone();
        seen.insert(set.to_bytes(), was.clone());
        wases.push(was);
    }
    let mut versions = Vec::new();
    let mut last: Option<&Was> = None;
    for ((set, _, at, prev), was) in sets.iter().zip(&wases) {
        let before: Vec<&Was> = prev.as_ref().map_or_else(|| last.into_iter().collect(), |prev| prev.iter().filter_map(|set| seen.get(&set.to_bytes())).collect());
        let change = match was {
            Was::NotHere => Some(Change::Unknown),
            _ if before.contains(&was) => None,
            Was::Absent if before.is_empty() => None,
            Was::Absent => Some(Change::Removed),
            Was::There(..) if before.iter().all(|before| **before == Was::Absent) => Some(Change::Added),
            Was::There(..) => Some(Change::Changed),
        };
        if let Some(change) = change {
            versions.push(Version { by: claims.signers(set)?, head: heads.contains(&set.to_bytes()), set: set.clone(), at: *at, change, was: was.clone() });
        }
        last = Some(was);
    }
    Ok(versions)
}

/// A version of a path that had something there, as `name@@/` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbered {
    /// Its number, counting from the oldest, with as many 0s before it as
    /// make every number the same length, so they sort as text.
    pub name: String,
    pub cid: Link,
    /// The size the directory naming it said it was.
    pub size: Option<u64>,
    /// When it was set, in seconds since the epoch.
    pub at: u64,
}

/// The versions of a log that had something there, oldest first, each
/// numbered from 1.
pub fn numbered(versions: &[Version]) -> Vec<Numbered> {
    let there: Vec<(&Link, Option<u64>, u64)> = versions.iter().filter_map(|version| match &version.was {
        Was::There(cid, size) => Some((cid, *size, version.at)),
        Was::Absent | Was::NotHere => None,
    }).collect();
    let width = there.len().to_string().len();
    there.into_iter().zip(1_usize..).map(|((cid, size, at), number)| Numbered { name: format!("{number:0width$}"), cid: cid.clone(), size, at }).collect()
}

/// Which version of a log a name says: by its number, with or without
/// the 0s before it, or as `-n`, the nth before what's there now, so `-1`
/// is the last before it, or, once it's gone, the last it was.
pub fn version_named(versions: &[Version], name: &str) -> Option<Numbered> {
    let mut numbered = numbered(versions);
    if let Some(back) = name.strip_prefix('-') {
        let back: usize = back.parse().ok().filter(|&back| back > 0)?;
        // What's there now isn't before itself
        if versions.last().is_some_and(|now| matches!(now.was, Was::There(..))) {
            numbered.pop();
        }
        return numbered.into_iter().rev().nth(back.checked_sub(1)?);
    }
    // Only digits, so `+1` isn't one
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number: usize = name.parse().ok()?;
    numbered.into_iter().nth(number.checked_sub(1)?)
}

/// The version of the directory a path is in that had one of these files
/// or directories there, by multihash, as `Catalog::wholes_of` gives those
/// a block is of.
///
/// That's `dir@@/<n>`, as the mount has it, if the directory's own
/// parent is still there to look it up in; else through the versions of
/// the nearest directory above whose parent is, `above@@/<n>/dir`. The
/// latest such version, or none if no version had one there.
pub fn folder_holding<S: std::hash::BuildHasher>(catalog: &Catalog, path: &Path, wholes: &std::collections::HashSet<Vec<u8>, S>) -> Result<Option<PathBuf>> {
    let (Some(mut at), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(None);
    };
    let mut rest = PathBuf::from(name);
    while let (Some(parent), Some(name)) = (at.parent(), at.file_name()) {
        if let Ok((anchor, rel)) = logged(catalog, at) {
            for version in numbered(&log(catalog, &anchor, &rel)?).into_iter().rev() {
                let had = find(catalog, &Path::new("cid").join(version.cid.to_string()).join(&rest)).ok().and_then(|found| found.at);
                if had.is_some_and(|had| wholes.contains(&had.multihash().to_bytes())) {
                    let mut versioned = name.to_os_string();
                    versioned.push("@@");
                    let found = under(parent.join(versioned).join(&version.name), &rest);
                    return Ok(found.parent().map(Path::to_path_buf));
                }
            }
            return Ok(None);
        }
        rest = under(Path::new(name).to_path_buf(), &rest);
        at = parent;
    }
    Ok(None)
}

/// A path with another under it, which may be nothing: not with a `/`
/// after it then, as `join` would put.
fn under(path: PathBuf, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() { path } else { path.join(rest) }
}

/// Set each anchor to what it is with marks over it: one set each, of
/// every head it has.
fn edit(catalog: &mut Catalog, edits: BTreeMap<Vec<u8>, (Link, Marks)>) -> Result<Vec<(Link, Link)>> {
    let mut done = Vec::new();
    for (anchor, marks) in edits.into_values() {
        let value = catalog.edit_value(catalog.anchor_value(&anchor)?, &marks)?;
        let heads: Vec<Link> = catalog.anchor_heads(&anchor)?.into_iter().map(|(set, ..)| set).collect();
        let wrote: Vec<crate::store::merge::Path> = marks.keys().map(|rel| rel.components().map(|part| part.as_os_str().as_bytes().to_vec()).collect()).collect();
        catalog.set_anchor_wrote(&anchor, &value, &heads, &wrote)?;
        done.push((anchor, value));
    }
    Ok(done)
}

/// Unlink what's at each path from the anchor naming it: one set for each
/// anchor, reading nothing under what's gone. Returns each anchor set and
/// what it is now.
pub fn remove(catalog: &mut Catalog, paths: &[Located]) -> Result<Vec<(Link, Link)>> {
    let mut edits: BTreeMap<Vec<u8>, (Link, Marks)> = BTreeMap::new();
    for located in paths {
        if located.rel.as_os_str().is_empty() {
            return Err(user(format!("{} is what an anchor is: remove a mount point of it instead", located.anchor)));
        }
        edits.entry(located.anchor.to_bytes()).or_insert_with(|| (located.anchor.clone(), Marks::new())).1.insert(located.rel.clone(), None);
    }
    edit(catalog, edits)
}

/// Make what's at a path an anchor of its own, set to it, and mounted
/// where it was: so it's versioned, kept and shared on its own. Returns
/// the new anchor.
pub fn promote(catalog: &mut Catalog, located: &Located) -> Result<Link> {
    let at = located.at.clone().ok_or_else(|| user("nothing's there"))?;
    if located.rel.as_os_str().is_empty() {
        return Err(user(format!("that's what {} is already", located.anchor)));
    }
    if let Some(mounted) = mount_point(catalog, &at)? {
        return Err(user(format!("that's a mount point already, of {mounted}")));
    }
    let anchor = catalog.new_anchor()?;
    catalog.set_anchor(&anchor, &at)?;
    let marks = Marks::from([(located.rel.clone(), Some(mount_point_of(catalog, &anchor)?))]);
    edit(catalog, BTreeMap::from([(located.anchor.to_bytes(), (located.anchor.clone(), marks))]))?;
    Ok(anchor)
}

/// A mount point of an anchor, as a mark names it: a symlink to
/// `/anchors/<anchor>`.
fn mount_point_of(catalog: &mut Catalog, anchor: &Link) -> Result<(Link, u64)> {
    let link = crate::dag::symlink_node(format!("/anchors/{anchor}").as_bytes(), catalog)?;
    Ok((link.cid.into(), link.tsize))
}

/// Where a new name goes: the anchor whose directory it'd be in, through
/// a mount point, and where in it. Refused if something's there already.
fn new_name(catalog: &Catalog, name: &Path) -> Result<(Link, PathBuf)> {
    let (Some(parent), Some(entry)) = (name.parent(), name.file_name()) else {
        return Err(user(format!("{}: not a name to link at", name.display())));
    };
    let dir = locate(catalog, parent)?;
    let mounted = dir.at.as_ref().map(|at| mount_point(catalog, at)).transpose()?.flatten();
    let (within, rel, value) = match mounted {
        Some(mounted) => (mounted.clone(), PathBuf::new(), catalog.anchor_value(&mounted)?),
        None => (dir.anchor, dir.rel, dir.at),
    };
    if let Some(value) = value
        && catalog.entry(&value, entry.as_bytes()).map_err(|e| user(format!("{}: {e}", parent.display())))?.is_some()
    {
        return Err(user(format!("{}: there already", name.display())));
    }
    Ok((within, rel.join(entry)))
}

/// What `link` did: where it named what, how, and whether it made an
/// anchor of it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    /// The path named: the one given, or under it, by the name of what's
    /// linked, if it's a directory that's there
    pub at: PathBuf,
    /// The block named, or the anchor a mount point names
    pub what: Link,
    /// Whether it's named by a mount point of its anchor
    pub by_anchor: bool,
    /// Whether the anchor was made now, of a folder
    pub anchored: bool,
}

/// How `link` names what's at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linking {
    /// An anchor or mount point by its anchor, anything else as it is now
    AsIs,
    /// A folder by anchor too, made one first
    ByAnchor,
    /// An anchor or mount point as what it is now too
    Snapshot,
}

/// Name what's at a path at another, as `ln` would, but a directory too.
///
/// It's taken from anywhere it's found: under `cid/` or `tags/` as well
/// as an anchor's. If the other's a directory, it's named in it by its
/// own name.
///
/// An anchor, or a mount point, is named by a mount point of its anchor,
/// as the mount's `ln` names one, so what's there is the same through
/// either name. Anything else is named as it is now, by its block,
/// nothing copied, and the two are apart from then on, as two copies are.
/// `ByAnchor`, a folder within an anchor is made an anchor of its own
/// first, mounted where it was too, as `promote` does, and named as one;
/// what's under `cid/` or `tags/` has no anchor to follow, so it's
/// refused. `Snapshot`, an anchor or mount point is named as what it is
/// now too.
pub fn link(catalog: &mut Catalog, from: &Path, to: &Path, linking: Linking) -> Result<Linked> {
    let found = find(catalog, from)?;
    let mounted = found.at.as_ref().map(|at| mount_point(catalog, at)).transpose()?.flatten();
    let anchor_itself = mounted.or_else(|| found.anchor.clone().filter(|_| found.rel.as_os_str().is_empty()));
    let to = match (find(catalog, to), from.file_name()) {
        (Ok(there), Some(name)) if is_dir(catalog, there.at.as_ref())? => to.join(name),
        _ => to.to_path_buf(),
    };
    new_name(catalog, &to)?;
    let nothing_yet = || user(format!("{}: nothing yet", from.display()));
    let (what, by_anchor, anchored) = match (anchor_itself, found.anchor, linking) {
        (Some(anchor), _, Linking::Snapshot) => (catalog.anchor_value(&anchor)?.ok_or_else(nothing_yet)?, false, false),
        (Some(anchor), ..) => (anchor, true, false),
        (None, Some(anchor), Linking::ByAnchor) => (promote(catalog, &Located { anchor, rel: found.rel, at: found.at.clone(), size: found.size })?, true, true),
        (None, None, Linking::ByAnchor) => return Err(user(format!("{}: of no anchor, so what's there won't change: link it as it is, without --anchor", from.display()))),
        (None, ..) => (found.at.clone().ok_or_else(nothing_yet)?, false, false),
    };
    let mark = if by_anchor {
        mount_point_of(catalog, &what)?
    } else {
        // The size the directory naming it says, if it's what's named,
        // else any other link's
        let size = match found.size.filter(|_| found.at.as_ref() == Some(&what)) {
            Some(size) => size,
            None => catalog.linked_size(what.multihash())?.unwrap_or_default(),
        };
        (what.clone(), size)
    };
    // Found again, as making an anchor may have moved where it goes
    let (within, rel) = new_name(catalog, &to)?;
    edit(catalog, BTreeMap::from([(within.to_bytes(), (within, Marks::from([(rel, Some(mark))])))]))?;
    Ok(Linked { at: to, what, by_anchor, anchored })
}

/// Whether what's there is a directory, through a mount point.
fn is_dir(catalog: &Catalog, at: Option<&Link>) -> Result<bool> {
    let Some(at) = at else {
        return Ok(false);
    };
    let at = match mount_point(catalog, at)? {
        Some(mounted) => match catalog.anchor_value(&mounted)? {
            Some(value) => value,
            // An anchor that's nothing yet is an empty directory
            None => return Ok(true),
        },
        None => at.clone(),
    };
    Ok(export::stat(catalog, &at)?.is_dir())
}

/// Link a view of the file at a path, at another where there's nothing.
///
/// It's a symlink the mount shows as the view itself: of the file's
/// contents, which it keeps, or if the file's an anchor, of whatever that
/// is. Returns what it's of.
pub fn link_view(catalog: &mut Catalog, inside: &Inside, file: &Path, name: &Path) -> Result<Link> {
    let found = find(catalog, file)?;
    let at = found.at.ok_or_else(|| user(format!("{}: nothing yet", file.display())))?;
    let anchor = match mount_point(catalog, &at)? {
        Some(mounted) => Some(mounted),
        None => found.anchor.filter(|_| found.rel.as_os_str().is_empty()),
    };
    let block = match &anchor {
        Some(anchor) => catalog.anchor_value(anchor)?.ok_or_else(|| user(format!("{}: nothing yet", file.display())))?,
        None => at,
    };
    let said = |e: std::io::Error| user(format!("{}: {e}", file.display()));
    if !matches!(Lens::Unixfs.read(&*catalog, &block).map_err(said)?, Node::Bytes(_)) {
        return Err(user(format!("{}: not a file", file.display())));
    }
    let kept = Viewed::default();
    let source = kept.unpacked(&*catalog, Source::new(block.clone()), inside, || views(catalog)).map_err(said)?;
    if kept.opened(&*catalog, &source, inside).map_err(said)?.is_none() {
        return Err(user(format!("{}: not something {} can open", file.display(), inside.name())));
    }

    let (within, rel) = new_name(catalog, name)?;
    let of = anchor.unwrap_or(block);
    let link = crate::dag::symlink_node(crate::view::target(&of, source.steps().iter().map(|(view, _)| view).chain([inside])).as_bytes(), catalog)?;
    let marks = Marks::from([(rel, Some((link.cid.into(), link.tsize)))]);
    edit(catalog, BTreeMap::from([(within.to_bytes(), (within, marks))]))?;
    Ok(of)
}

#[cfg(test)]
mod tests;
