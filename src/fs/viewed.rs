//! What's at a path through a view of a file, for commands to read as the
//! mount shows it: `photos.zip@zip/2019/a.jpg`, or through a view linked by
//! `hk view`. It has no CID, as it's no block of its own.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use super::{find, mount_point, names_of, user};
use crate::cid::CidRef as _;
use crate::export::{self, Kind, entry_name, given_meta, given_time};
use crate::model::Link;
use crate::store::{Catalog, Result};
use crate::view::through::{Source, Viewed, asked, below};
use crate::view::Inside;

/// What's at a path in a view.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    source: Source,
    inside: Inside,
    path: Vec<u8>,
}

/// What a path through a view leads to, and what's kept of reading it.
pub struct InView {
    place: Place,
    kept: Viewed,
}

/// What's at a path, if it goes through a view. None if it doesn't, or
/// leads nowhere before it reaches one: `find` says why. A name that's
/// there wins over a view's, as in the mount.
pub fn in_view(catalog: &Catalog, path: &Path) -> Result<Option<InView>> {
    let kept = Viewed::default();
    Ok(place_at(catalog, &kept, &names_of(path)?)?.map(|place| InView { place, kept }))
}

fn place_at(catalog: &Catalog, kept: &Viewed, names: &[Vec<u8>]) -> Result<Option<Place>> {
    // The deepest that's there without a view, or is asked for one
    for (i, name) in names.iter().enumerate().rev() {
        let (before, after) = (names.get(..i).unwrap_or_default(), names.get(i.saturating_add(1)..).unwrap_or_default());
        let there = [before, std::slice::from_ref(name)].concat();
        let mut place = if let Some(at) = at(catalog, &there) {
            match linked(catalog, &at)? {
                Some(place) => place,
                None => return Ok(None),
            }
        } else {
            let Some((stem, inside)) = view_asked(name) else {
                continue;
            };
            let file = [before, &[stem.to_vec()]].concat();
            // It may be a view's itself, as a gzip's is in `a.tgz@gzip@tar`
            let source = match at(catalog, &file) {
                Some(at) => match linked(catalog, &at)? {
                    Some(place) => deeper(&place)?,
                    None => Source::new(contents(catalog, at)?),
                },
                None => match place_at(catalog, kept, &file)? {
                    Some(place) => deeper(&place)?,
                    None => continue,
                },
            };
            opened(catalog, kept, source, inside, &file)?
        };
        for name in after {
            place = step(catalog, kept, &place, name)?;
        }
        return Ok(Some(place));
    }
    Ok(None)
}

/// What's at a path that goes through no view.
fn at(catalog: &Catalog, names: &[Vec<u8>]) -> Option<Link> {
    let path: PathBuf = names.iter().map(|name| std::ffi::OsStr::from_bytes(name)).collect();
    find(catalog, &path).ok()?.at
}

/// A name asking for a view known here: the file's name, and the view.
fn view_asked(name: &[u8]) -> Option<(&[u8], Inside)> {
    let (stem, view) = asked(name)?;
    Some((stem, Inside::named(view)?))
}

/// What's at a block, or through a mount point, what its anchor is.
fn contents(catalog: &Catalog, at: Link) -> Result<Link> {
    let block = match mount_point(catalog, &at)? {
        Some(anchor) => catalog.anchor_value(&anchor)?.ok_or_else(|| user(format!("{anchor} is nothing yet")))?,
        None => at,
    };
    readable(catalog, &block)?;
    Ok(block)
}

/// Refuse a block another of the host's accounts has here but this one
/// doesn't, as one that's not here is.
fn readable(catalog: &Catalog, block: &Link) -> Result<()> {
    if !catalog.visible(block.multihash())? {
        catalog.fetch_missing(std::slice::from_ref(block));
        if !catalog.visible(block.multihash())? {
            return Err(user(format!("block {block} not found")));
        }
    }
    Ok(())
}

/// The view a block is, if it's one linked by `hk view` that's known here.
fn linked(catalog: &Catalog, at: &Link) -> Result<Option<Place>> {
    let Kind::Symlink(target) = export::stat(catalog, at)? else {
        return Ok(None);
    };
    let Some((of, inside)) = crate::view::linked(&target).and_then(|(of, view)| Some((of, Inside::named(view)?))) else {
        return Ok(None);
    };
    let block = if crate::claim::is_anchor(&of) {
        catalog.anchor_value(&of)?.ok_or_else(|| user(format!("{of} is nothing yet")))?
    } else {
        of
    };
    readable(catalog, &block)?;
    Ok(Some(Place { source: Source::new(block), inside, path: Vec::new() }))
}

fn deeper(place: &Place) -> Result<Source> {
    place.source.deeper(place.inside, place.path.clone()).ok_or_else(|| user("too many views, one in another"))
}

fn opened(catalog: &Catalog, kept: &Viewed, source: Source, inside: Inside, file: &[Vec<u8>]) -> Result<Place> {
    if kept.opened(catalog, &source, inside)?.is_none() {
        let name = file.last().map(|name| String::from_utf8_lossy(name)).unwrap_or_default();
        return Err(user(format!("{name}: not something {} can open", inside.name())));
    }
    Ok(Place { source, inside, path: Vec::new() })
}

/// What a name in a directory of a view is.
fn step(catalog: &Catalog, kept: &Viewed, place: &Place, name: &[u8]) -> Result<Place> {
    let here = Place { path: below(&place.path, name), ..place.clone() };
    match kept.kind(catalog, (&here.source, here.inside), &here.path) {
        Ok(_) => Ok(here),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            let (stem, inside) = view_asked(name).ok_or_else(|| user(format!("{}: not there", String::from_utf8_lossy(&here.path))))?;
            let file = step(catalog, kept, place, stem)?;
            opened(catalog, kept, deeper(&file)?, inside, &[stem.to_vec()])
        },
        Err(e) => Err(e.into()),
    }
}

impl InView {
    /// The block it's read out of.
    pub const fn block(&self) -> &Link { self.place.source.block() }

    /// Where it's from, as a path any command takes: `cid/<cid>@zip/a.jpg`.
    pub fn path(&self) -> String {
        let mut out = format!("cid/{}", self.block());
        for (inside, path) in self.place.source.steps().iter().map(|(inside, path)| (*inside, path)).chain([(self.place.inside, &self.place.path)]) {
            out.push('@');
            out.push_str(inside.name());
            if !path.is_empty() {
                out.push('/');
                out.push_str(&String::from_utf8_lossy(path));
            }
        }
        out
    }

    /// What it is.
    pub fn kind(&self, catalog: &Catalog) -> io::Result<Kind> { self.kind_at(catalog, &self.place.path) }

    fn kind_at(&self, catalog: &Catalog, path: &[u8]) -> io::Result<Kind> {
        self.kept.kind(catalog, (&self.place.source, self.place.inside), path)
    }

    /// The names in it, if it's a directory.
    pub fn names(&self, catalog: &Catalog) -> io::Result<Vec<Vec<u8>>> { self.names_at(catalog, &self.place.path) }

    fn names_at(&self, catalog: &Catalog, path: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        Ok(self.kept.list(catalog, (&self.place.source, self.place.inside), path)?.into_iter().map(|(name, _)| name).collect())
    }

    /// Write a file's contents out.
    pub fn cat(&self, catalog: &Catalog, out: &mut dyn Write) -> io::Result<()> {
        match self.kind(catalog)? {
            Kind::File(..) => self.write(catalog, &self.place.path, out),
            Kind::Directory(_) => Err(io::Error::new(io::ErrorKind::IsADirectory, "this is a directory, not a file")),
            Kind::Symlink(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "this is a symlink, not a file")),
        }
    }

    fn write(&self, catalog: &Catalog, path: &[u8], out: &mut dyn Write) -> io::Result<()> {
        self.kept.bytes(catalog, &self.place.source.within(self.place.inside, path.to_vec()))?.ok_or(io::ErrorKind::IsADirectory)?.write_to(out)
    }

    /// Write it out to `dest`, which mustn't exist yet, as `export::get`
    /// does what's at a CID.
    pub fn get(&self, catalog: &Catalog, dest: &Path) -> io::Result<()> {
        let mut left = vec![(self.place.path.clone(), dest.to_path_buf())];
        let mut dirs = Vec::new();
        while let Some((path, dest)) = left.pop() {
            let said = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", String::from_utf8_lossy(&path)));
            match self.kind_at(catalog, &path).map_err(said)? {
                Kind::Directory(meta) => {
                    fs::create_dir(&dest)?;
                    for name in self.names_at(catalog, &path)?.into_iter().rev() {
                        left.push((below(&path, &name), dest.join(entry_name(&name)?)));
                    }
                    dirs.push((dest, meta));
                },
                Kind::File(_, meta) => {
                    // create_new fails rather than following an existing symlink
                    let mut file = io::BufWriter::new(File::create_new(&dest)?);
                    self.write(catalog, &path, &mut file).map_err(said)?;
                    file.flush()?;
                    given_meta(file.get_ref(), meta)?;
                },
                Kind::Symlink(target) => std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(&target), &dest)?,
            }
        }
        // Once all that's in each is there, as each thing made in it moves
        // its time
        dirs.into_iter().rev().try_for_each(|(dir, meta)| given_time(&dir, meta))
    }
}
