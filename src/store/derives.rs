//! Saying what was made from what (`claim::Derive`): a PDF from its
//! Markdown, a transcript from a recording.
//!
//! It's said of contents, as an attribute is, but isn't said again of what
//! they're changed to: edited, what was made is no longer only that, and
//! what it was made from is now something else. So what's made from an
//! older version of a file can be told from what's made from it as it is.

use std::collections::BTreeMap;

use super::{Catalog, Claim, Error, Key, Result};
use crate::cid::CidRef as _;
use crate::claim::{Derive, Tomb};
use crate::model::Link;

impl Catalog {
    /// Say something was made from these, and how, if that's known: the
    /// claim, unless it's been said already.
    pub fn say_made(&self, made: &Link, from: &[Link], by: Option<&str>) -> Result<Option<Link>> {
        let derive = Derive::new([made.clone()], from.iter().cloned(), by.map(str::to_owned))
            .ok_or_else(|| Error::User("something's made from other things, one at least, and how in words if at all".into()))?;
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        if self.made_from(made.multihash())?.iter().any(|said| said.from() == derive.from() && said.by() == derive.by()) {
            return Ok(None);
        }
        // A tomb is forever, so saying it again takes the next time that
        // hasn't been taken back, as a tag does
        let mut n = 0u64;
        loop {
            let claim = Claim::Derive(derive.clone().again(n));
            if !claims.retracted(&claim.cid())? {
                return self.put_claim(&claim).map(Some);
            }
            n = n.saturating_add(1);
        }
    }

    /// Take back that something was made from these, or from anything, if
    /// none's given. What else it was said with them to be made from still
    /// stands. Returns the tombs.
    pub fn unsay_made(&self, made: &Link, from: &[Link]) -> Result<Vec<Link>> {
        let gone = |source: &Link| from.is_empty() || from.iter().any(|from| from.multihash() == source.multihash());
        let mut tombs = Vec::new();
        for derive in self.made_from(made.multihash())? {
            if !derive.from().iter().any(gone) {
                continue;
            }
            let tomb = Tomb::new([Claim::Derive(derive.clone()).cid()]).ok_or(Error::NoClaims)?;
            tombs.push(self.put_claim(&Claim::Tomb(tomb))?);
            let rest: Vec<Link> = derive.from().iter().filter(|source| !gone(source)).cloned().collect();
            if !rest.is_empty() {
                self.say_made(made, &rest, derive.by())?;
            }
        }
        Ok(tombs)
    }

    /// What's said of what a block was made from.
    pub fn made_from(&self, made: Key<'_>) -> Result<Vec<Derive>> {
        self.derives(made, false)
    }

    /// What's said of what was made from a block.
    pub fn made_into(&self, source: Key<'_>) -> Result<Vec<Derive>> {
        self.derives(source, true)
    }

    /// All that's said of what was made from what.
    pub fn all_made(&self) -> Result<Vec<Derive>> {
        self.claims.as_ref().ok_or(Error::NoClaims)?.all_derives()
    }

    fn derives(&self, block: Key<'_>, as_source: bool) -> Result<Vec<Derive>> {
        let claims = self.claims.as_ref().ok_or(Error::NoClaims)?;
        let Some(id) = self.db.lookup(block)? else {
            return Ok(Vec::new());
        };
        let mut found = BTreeMap::new();
        for id in self.alike(id)? {
            for derive in claims.derives_on(id, as_source)? {
                found.insert(Claim::Derive(derive.clone()).cid().to_bytes(), derive);
            }
        }
        Ok(found.into_values().collect())
    }
}
