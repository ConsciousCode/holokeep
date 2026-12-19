//! Checking `Same` claims: that their targets are the same, read through
//! the claim's lens.
//!
//! A CID's codec says how to decode a block, not what it means: a UnixFS
//! file's root decodes as a dag-pb node, while the file is what the UnixFS
//! ADL reads from it and the blocks under it. So a `Same` claim names how
//! its targets are read, its *lens*, and they're the same if they read
//! the same through it:
//!
//! - No lens: each codec's own data model. dag-cbor, dag-json and dag-pb
//!   holding one value are the same, and a raw block is its bytes, as a
//!   dag-cbor byte string holding them is.
//! - `unixfs`: what the UnixFS ADL reads. A file is its contents, however
//!   it's chunked and laid out, and a raw block, a file of its bytes, so
//!   a whole file's multihash is the same as its root. A directory is its
//!   entries, each name's CID, whether it's basic or a HAMT, and a symlink
//!   its target.
//!
//! A raw target beside others is checked by its multihash, against what
//! they read as, so it needn't be fetched: a kept file's whole multihash
//! is no block anyone can get. Other lenses can't be checked yet. What a
//! lens reads is `view`'s to say, so any there is can be checked.

use std::io::{self, Write};

use sha2::{Digest, Sha256};

use crate::block::IDENTITY;
use crate::cid::{BaseCid, CidRef, RAW_CODEC};
use crate::export::Fetch;
use crate::model::{Ipld, Link};
use crate::multihash::{DefaultDigest, Multihash, MultihashDigest, MultihashFunc};
use crate::view::{self, Lens, Node};

/// The lens of the UnixFS ADL.
pub use crate::view::UNIXFS;

/// sha2-256's multihash code.
const SHA2_256: u64 = 0x12;

/// How much of a file is kept to check multihashes other than sha2-256
/// against, which are hashed once it's all read.
const KEPT: usize = 64 << 20;

/// Why targets weren't found the same.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} and {1} aren't the same")]
    Differ(Link, Link),
    #[error("{0} can't be read through {1}")]
    Unreadable(Link, String),
    #[error("{0}: {1}")]
    Io(Link, io::Error),
    #[error("no lens {0} is known")]
    Lens(String),
}

/// Whether the targets are the same, read through `lens`, as a `Same`
/// claim of them would say.
pub fn check(src: &impl Fetch, targets: &[Link], lens: Option<&str>) -> Result<(), Error> {
    let lens = Lens::named(lens).ok_or_else(|| Error::Lens(lens.unwrap_or_default().to_owned()))?;
    // Raw targets are checked by their multihashes, against what the others
    // read as, unless they're all raw: then the first is read
    let (raw, read): (Vec<&Link>, Vec<&Link>) = targets.iter().partition(|target| target.codec() == RAW_CODEC);
    let (read, raw) = if read.is_empty() {
        (raw.get(..1).unwrap_or_default().to_vec(), raw.get(1..).unwrap_or_default().to_vec())
    }
    else {
        (read, raw)
    };
    let mut first: Option<(&Link, Read, Option<Hashed>)> = None;
    for target in read {
        let (got, hashed) = read_through(src, target, lens)?;
        match &first {
            None => first = Some((target, got, hashed)),
            Some((other, theirs, _)) if *theirs != got => return Err(Error::Differ((*other).clone(), target.clone())),
            Some(_) => {},
        }
    }
    let Some((reference, _, hashed)) = first else {
        return Ok(());
    };
    for target in raw {
        let Some(hashed) = &hashed else {
            // A raw block is bytes, and this isn't
            return Err(Error::Differ(reference.clone(), target.clone()));
        };
        if !hashed.matches(target)? {
            return Err(Error::Differ(reference.clone(), target.clone()));
        }
    }
    Ok(())
}

/// The lens's name, as people see it.
pub fn named(lens: Option<&str>) -> &str {
    lens.unwrap_or(view::DATA)
}

/// What a target reads as, enough to tell it from others.
#[derive(PartialEq, Eq)]
enum Read {
    /// Bytes: how many, and their sha2-256.
    Bytes(u64, [u8; 32]),
    /// A map many blocks may hold, as each key and what it says, sorted.
    Map(Vec<(Vec<u8>, Vec<u8>)>),
    /// Any other value. Equal ones encode alike, canonically.
    Value(Vec<u8>),
}

fn read_through(src: &impl Fetch, target: &Link, lens: Lens) -> Result<(Read, Option<Hashed>), Error> {
    if !lens.reads(target.codec()) {
        return Err(Error::Unreadable(target.clone(), lens.name().to_owned()));
    }
    let io = |e| Error::Io(target.clone(), e);
    let canonical = |value: &Ipld| crate::dagcbor::to_vec(value).map_err(|_| Error::Unreadable(target.clone(), lens.name().to_owned()));
    let mut hashed = Hashed::default();
    match lens.read(src, target).map_err(io)? {
        Node::Bytes(bytes) => bytes.write_to(&mut hashed).map_err(io)?,
        Node::Value(Ipld::Bytes(bytes)) => hashed.write_all(&bytes).map_err(io)?,
        Node::Value(value) => return Ok((Read::Value(canonical(&value)?), None)),
        Node::Map(map) => {
            let mut entries = map.entries().map_err(io)?.into_iter()
                .map(|(key, value)| Ok((key, canonical(&value)?)))
                .collect::<Result<Vec<_>, Error>>()?;
            entries.sort();
            return Ok((Read::Map(entries), None));
        },
    }
    Ok((Read::Bytes(hashed.len, hashed.sha256.clone().finalize().into()), Some(hashed)))
}

/// A file's bytes as they're read, hashed with sha2-256, and kept while
/// they're few enough to hash otherwise.
#[derive(Default)]
pub(crate) struct Hashed {
    sha256: Sha256,
    len: u64,
    kept: Option<Vec<u8>>,
    /// More than `KEPT` was read, so none is.
    over: bool,
}

impl Write for Hashed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sha256.update(buf);
        self.len = self.len.saturating_add(crate::dag::len64(buf));
        if !self.over {
            let kept = self.kept.get_or_insert_with(Vec::new);
            if kept.len().saturating_add(buf.len()) > KEPT {
                self.kept = None;
                self.over = true;
            }
            else {
                kept.extend_from_slice(buf);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

impl Hashed {
    /// Whether a raw block's multihash is of these bytes.
    pub(crate) fn matches(&self, target: &Link) -> Result<bool, Error> {
        let multihash = target.multihash();
        if multihash.code() == SHA2_256 {
            return Ok(multihash.digest_ref() == self.sha256.clone().finalize().as_slice());
        }
        let Some(kept) = self.kept.as_deref().or(if self.len == 0 { Some(&[]) } else { None }) else {
            return Err(Error::Unreadable(target.clone(), format!("{UNIXFS}, but by sha2-256 alone, since it's over {} MiB", KEPT >> 20)));
        };
        if multihash.code() == IDENTITY {
            return Ok(multihash.digest_ref() == kept);
        }
        let func = MultihashFunc::try_from(multihash.code())
            .map_err(|_| Error::Unreadable(target.clone(), format!("{UNIXFS}, its hash function 0x{:x} being unknown", multihash.code())))?;
        let ours: Multihash<DefaultDigest> = func.digest(kept)
            .map_err(|_| Error::Unreadable(target.clone(), UNIXFS.to_owned()))?;
        Ok(ours.digest_ref() == multihash.digest_ref())
    }
}
