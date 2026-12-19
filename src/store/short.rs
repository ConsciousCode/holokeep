//! Short names for CIDs, to read in a listing and type back.
//!
//! One is the last [`LEN`] characters of a CID as it's written: the end,
//! as every CID starts alike, an anchor's for 21 characters. That's 56 to
//! 60 bits of its hash, plenty to tell apart what one repo knows, and
//! it's found in the full CID by eye or `grep`. It means something only to
//! a repo that knows of the block already ([`Catalog::by_short`]), so it's
//! for the command line alone: what's signed, stored, configured or sent
//! names a CID in full.
//!
//! An identity CID ends in its contents, not in a hash of them: a claim
//! about a block may end as the block's own CID does, and every view a
//! user has of an anchor ends in their key. So those have no short name,
//! but for an anchor, which ends in its random bytes.

use std::collections::BTreeSet;
use std::fmt;

use super::{Catalog, RefIndex as _, Result, decode_key};
use crate::block::IDENTITY;
use crate::cid::{BaseCid, CidRef, CidVersion};
use crate::model::Link;
use crate::multihash::Multihash;

/// How many characters a short name is.
pub const LEN: usize = 12;

/// The fewest characters of a CID's end it's looked for by.
const LEAST: usize = 8;

/// How many bytes of every multihash's end are indexed (`multihashes_end`),
/// which is as many as a short name has whole.
pub(super) const INDEXED: usize = 7;

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// Whether a CID's end tells it apart (see the module's notes). A `CIDv0`
/// isn't written in base32, so it has no short name either.
fn ends_apart(cid: &Link) -> bool {
    cid.version() == CidVersion::V1 && (cid.hashcode() != IDENTITY || (crate::claim::is_anchor(cid) && crate::claim::viewed(cid).is_none()))
}

/// A CID by its short name, or in full if it has none.
pub struct Short<'a>(pub &'a Link);

impl fmt::Display for Short<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.0.to_string();
        let end = text.len().checked_sub(LEN).filter(|_| ends_apart(self.0)).and_then(|at| text.get(at..));
        f.write_str(end.unwrap_or(&text))
    }
}

/// The last whole bytes of every CID that ends with this text. How long a
/// CID is decides how many 0 bits pad its last character, so there's an
/// answer for each number of them the text may have. None if it can't be
/// the end of one, or is too short to look for.
fn tails(text: &str) -> Vec<Vec<u8>> {
    if text.len() < LEAST {
        return Vec::new();
    }
    let mut bits: Vec<bool> = Vec::new();
    for char in text.bytes() {
        let Some(value) = ALPHABET.iter().position(|&letter| letter == char) else {
            return Vec::new();
        };
        bits.extend([16, 8, 4, 2, 1].map(|bit| value & bit != 0));
    }
    (0..5)
        .filter(|&pad| bits.iter().rev().take(pad).all(|bit| !bit))
        .map(|pad| {
            let (_, bytes) = bits.get(..bits.len().saturating_sub(pad)).unwrap_or_default().as_rchunks::<8>();
            bytes.iter().map(|byte| byte.iter().fold(0, |byte, &bit| (byte << 1) | u8::from(bit))).collect()
        })
        .collect()
}

impl Catalog {
    /// The blocks, claims and anchors known here whose CIDs end with this
    /// text, 8 characters of one or more: none if it can't be one's end,
    /// and several if it doesn't tell them apart. A short name's looked up
    /// by its end, which is indexed; with fewer characters, every multihash
    /// known is read, about 100 ms for a million.
    pub fn by_short(&self, text: &str) -> Result<Vec<Link>> {
        let tails = tails(text);
        if tails.is_empty() {
            return Ok(Vec::new());
        }
        let keys: BTreeSet<Vec<u8>> = tails.iter().map(|tail| self.ending(tail)).collect::<Result<Vec<_>>>()?.into_iter().flatten().collect();
        let mut found = Vec::new();
        for key in keys {
            let cids = self.cids_known(&decode_key("router", &key)?)?;
            found.extend(cids.into_iter().find(|cid| ends_apart(cid) && cid.to_string().ends_with(text)));
        }
        Ok(found)
    }

    /// The multihashes known here that end with these bytes, or with as
    /// many of them as are indexed.
    fn ending(&self, tail: &[u8]) -> Result<Vec<Vec<u8>>> {
        let indexed = tail.len().checked_sub(INDEXED).and_then(|from| tail.get(from..));
        let sql = format!("SELECT multihash FROM multihashes WHERE substr(multihash, -{}) = ?1", if indexed.is_some() { INDEXED } else { tail.len() });
        let keys = self.db.conn()
            .prepare_cached(&sql)?
            .query_map([indexed.unwrap_or(tail)], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(keys)
    }

    /// The CIDs a multihash is known by here: those its block was put
    /// under, or for one that's not here, what a block or claim linking to
    /// it calls it.
    fn cids_known(&self, key: &Multihash) -> Result<Vec<Link>> {
        if key.code() == IDENTITY {
            return Ok(crate::claim::dissolved_cid(key.digest_ref()).into_iter().collect());
        }
        let cids = self.cids(key.as_ref())?;
        if !cids.is_empty() {
            return Ok(cids);
        }
        for source in self.backrefs(key.as_ref())? {
            let Some(block) = self.read_block(source.as_ref())? else {
                continue;
            };
            let links = crate::links::links(block.cid().codec(), block.data()).unwrap_or_default();
            if let Some(link) = links.into_iter().find(|link| link.multihash() == key.as_ref()) {
                return Ok(vec![link]);
            }
        }
        Ok(Vec::new())
    }
}
