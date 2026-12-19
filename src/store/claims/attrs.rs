//! Attributes as rows (`claim::Attr`): what's said of a block, and what
//! says a word.

use std::collections::HashSet;

use rusqlite::{OptionalExtension as _, params};

use super::{ClaimStore, Error, Id, LIVE, NAME, Result, link};
use crate::cid::CidRef as _;
use crate::claim::{Attr, Claim};
use crate::model::Link;

fn read(data: &[u8]) -> Result<Attr> {
    match Claim::parse(data) {
        Some(Claim::Attr(attr)) => Ok(attr),
        _ => Err(Error::Invalid { store: NAME, reason: "an attr claim that isn't one".into() }),
    }
}

impl ClaimStore {
    /// The attribute in a row.
    pub(super) fn attr(&self, id: Id) -> Result<Attr> {
        let data: Vec<u8> = self.db.conn().prepare_cached("SELECT data FROM attr_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
        read(&data)
    }

    /// An attribute by its claim's CID, if it's here or held in it.
    pub fn attr_by(&self, cid: &Link) -> Result<Option<Attr>> {
        if let Some(Claim::Attr(attr)) = crate::claim::dissolved(cid) {
            return Ok(Some(attr));
        }
        match self.row_of(cid.multihash())? {
            Some((id, kind)) if kind == "attr" => self.attr(id).map(Some),
            _ => Ok(None),
        }
    }

    /// The attributes of a block that count for the acting user, replaced
    /// or not.
    pub(in crate::store) fn attrs_on(&self, target: Id) -> Result<Vec<Attr>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT a.data FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN attr_claims a ON a.id = c.id
                 WHERE t.target = ?1 AND c.kind = 'attr' AND {LIVE}"
            ))?
            .query_map([target], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|data| read(data)).collect()
    }

    /// What anyone's said an attribute of, replaced or not, with its text:
    /// not what a machine worked out.
    pub(in crate::store) fn texts(&self) -> Result<Vec<(Id, String)>> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT t.target, a.text FROM attr_claims a JOIN claim_targets t ON t.claim = a.id
                 WHERE a.text IS NOT NULL AND substr(a.name, 1, 3) <> ?1",
            )?
            .query_map([Attr::WORKED_OUT], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// What has a tag whose name a test picks, by each tag's name.
    pub(in crate::store) fn tagged_by(&self, picks: impl Fn(&str) -> bool) -> Result<HashSet<Id>> {
        let tags: Vec<(Id, Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached("SELECT m.id, g.into_prefix, m.multihash FROM (SELECT DISTINCT into_, into_prefix FROM group_claims) g JOIN multihashes m ON m.id = g.into_")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut found = HashSet::new();
        for (id, prefix, multihash) in tags {
            let tag = link(&prefix, &multihash)?;
            if crate::claim::tag_name(&tag).is_some_and(&picks) {
                let mut has = self.db.conn().prepare_cached(&format!(
                    "SELECT t.target FROM group_claims g JOIN claims c ON c.id = g.id JOIN claim_targets t ON t.claim = c.id WHERE g.into_ = ?1 AND {LIVE}"
                ))?;
                for target in has.query_map([id], |row| row.get(0))? {
                    found.insert(target?);
                }
            }
        }
        Ok(found)
    }

    /// What a set says its anchors are, if it's here.
    pub(in crate::store) fn set_value(&self, set: &Link) -> Result<Option<Link>> {
        let Some((id, _)) = self.row_of(set.multihash())? else {
            return Ok(None);
        };
        self.db.conn()
            .prepare_cached("SELECT s.value_prefix, v.multihash FROM set_claims s JOIN multihashes v ON v.id = s.value WHERE s.id = ?1")?
            .query_row(params![id], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)))
            .optional()?
            .map(|(prefix, multihash)| link(&prefix, &multihash))
            .transpose()
    }
}
