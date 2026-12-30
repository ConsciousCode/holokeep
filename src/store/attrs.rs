//! What's said of files and directories by name: notes, where they're
//! from, and whatever else an extended attribute says (`claim::Attr`).
//!
//! What's said is said of contents, so it goes where they go, whatever
//! they're named: to each copy, till one's changed. Saving a file through
//! the mount makes a node of it with its own mtime, so a copy may be
//! another block around the same leaves: what's said of one is said of
//! each ([`Catalog::alike`]).
//!
//! When an anchor's set, what was said of each thing that's changed is
//! said again of what's at its path now, after the claim it's from, as
//! a fork follows a file; and tags are given again likewise. What a
//! machine worked out isn't, as it may not be so of the new contents.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusqlite::OptionalExtension as _;

use super::{Catalog, Claim, ClaimStore, Error, Id, Key, Result, names};
use crate::cid::CidRef as _;
use crate::claim::{Attr, Value};
use crate::model::Link;
use crate::unixfs::DataType;

/// An attribute's latest claims, which none about the same thing replaces,
/// latest first: more than one only where machines said different things,
/// neither knowing of the other.
pub type Heads = Vec<(Link, Attr)>;

/// How far `Catalog::carry_late` came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Late {
    /// The row of the last sign looked at, to go on from.
    pub last: Id,
    /// How many signs were looked at.
    pub looked: usize,
    /// How many blocks had what was said of them carried.
    pub carried: usize,
}

/// The most claims looked back through for where one came from.
const FURTHEST: usize = 10_000;

impl Catalog {
    fn claim_store(&self) -> Result<&ClaimStore> {
        self.claims.as_deref().ok_or(Error::NoClaims)
    }

    /// A file's leaves, or whatever else it's of, in order; none if it's no
    /// file, or holds some of its contents itself.
    fn pieces(&self, file: Id) -> Result<Option<Vec<Id>>> {
        let conn = self.db.conn();
        let plain: Option<bool> = conn
            .prepare_cached("SELECT type = ?2 AND coalesce(length(data), 0) = 0 FROM unixfs_nodes WHERE block = ?1")?
            .query_row([file, i64::try_from(u64::from(DataType::File)).unwrap_or_default()], |row| row.get(0))
            .optional()?;
        if plain != Some(true) {
            return Ok(None);
        }
        let pieces = conn.prepare_cached("SELECT target FROM unixfs_links WHERE node = ?1 ORDER BY idx")?
            .query_map([file], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(pieces))
    }

    /// The blocks that are the same file as one, by what they're made of:
    /// itself, and those with the same leaves, whatever mode and mtime each
    /// says.
    pub(super) fn alike(&self, block: Id) -> Result<BTreeSet<Id>> {
        let mut alike = BTreeSet::from([block]);
        let conn = self.db.conn();
        let is_node = |id: Id| -> Result<bool> { Ok(conn.prepare_cached("SELECT 1 FROM unixfs_nodes WHERE block = ?1")?.exists([id])?) };
        let pieces = match self.pieces(block)? {
            Some(pieces) => pieces,
            // A leaf's a file of its own
            None if !is_node(block)? => vec![block],
            None => return Ok(alike),
        };
        let Some(&first) = pieces.first() else {
            return Ok(alike);
        };
        if pieces.len() == 1 && !is_node(first)? {
            alike.insert(first);
        }
        let wholes: Vec<Id> = conn.prepare_cached("SELECT DISTINCT node FROM unixfs_links WHERE target = ?1 AND name = x''")?
            .query_map([first], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for whole in wholes {
            if self.pieces(whole)?.as_ref() == Some(&pieces) {
                alike.insert(whole);
            }
        }
        Ok(alike)
    }

    /// Each attribute's latest claims, those that take one away included.
    fn said(&self, target: Key<'_>) -> Result<BTreeMap<String, Heads>> {
        let claims = self.claim_store()?;
        let Some(id) = self.db.lookup(target)? else {
            return Ok(BTreeMap::new());
        };
        let mut all: BTreeMap<Vec<u8>, (Link, Attr)> = BTreeMap::new();
        for id in self.alike(id)? {
            for attr in claims.attrs_on(id)? {
                let cid = Claim::Attr(attr.clone()).cid();
                all.insert(cid.to_bytes(), (cid, attr));
            }
        }
        let replaced: HashSet<Vec<u8>> = all.values().flat_map(|(_, attr)| attr.prev()).map(Link::to_bytes).collect();
        let mut said: BTreeMap<String, Heads> = BTreeMap::new();
        for (_, (cid, attr)) in all.into_iter().filter(|(cid, _)| !replaced.contains(cid)) {
            said.entry(attr.name().to_owned()).or_default().push((cid, attr));
        }
        for heads in said.values_mut() {
            heads.sort_by_key(|(cid, attr)| std::cmp::Reverse((attr.said(), cid.to_bytes())));
        }
        Ok(said)
    }

    /// What's said of a block or anchor now, by attribute: the latest first,
    /// where machines differ.
    pub fn attrs_of(&self, target: Key<'_>) -> Result<BTreeMap<String, Heads>> {
        let mut said = self.said(target)?;
        for heads in said.values_mut() {
            heads.retain(|(_, attr)| attr.value().is_some());
        }
        said.retain(|_, heads| !heads.is_empty());
        Ok(said)
    }

    /// Say an attribute of a block or anchor, in place of whatever it was,
    /// or with no value, take it away. Returns the claim saying so, or none
    /// if that's what's said already.
    pub fn set_attr(&self, target: &Link, name: &str, value: Option<Value>) -> Result<Option<Link>> {
        let heads = self.said(target.multihash())?.remove(name).unwrap_or_default();
        let as_is = match heads.as_slice() {
            [] => value.is_none(),
            [(_, attr)] => attr.value() == value.as_ref(),
            _ => false,
        };
        if as_is {
            return Ok(None);
        }
        let attr = Attr::new([target.clone()], name, value)
            .ok_or_else(|| Error::User(format!("an attribute's name is up to {} bytes, with no tabs or newlines", Attr::LONGEST)))?
            .at((!name.starts_with(Attr::WORKED_OUT)).then(super::now))
            .after(heads.into_iter().map(|(cid, _)| cid).collect());
        self.put_claim(&Claim::Attr(attr)).map(Some)
    }

    /// Say when a file or directory being imported was last modified: each
    /// time it's imported with, none in place of another, as a copy of it
    /// may have lost its own. The epoch itself is what's shown when no one
    /// knows, so it isn't said.
    pub fn say_mtime(&self, target: &Link, mtime: i64) -> Result<()> {
        if mtime != 0 && let Some(attr) = Attr::new([target.clone()], Attr::MTIME, Some(Value::Integer(mtime.into()))) {
            self.put_claim(&Claim::Attr(attr))?;
        }
        Ok(())
    }

    /// When a file or directory was last modified, if its import said: the
    /// earliest said, as what copies a file may only make it later.
    pub fn mtime_of(&self, block: Key<'_>) -> Result<Option<i64>> {
        let (Some(claims), Some(id)) = (&self.claims, self.db.lookup(block)?) else {
            return Ok(None);
        };
        Ok(claims.attrs_on(id)?.iter()
            .filter(|attr| attr.name() == Attr::MTIME)
            .filter_map(|attr| match attr.value() {
                Some(Value::Integer(mtime)) => i64::try_from(*mtime).ok(),
                _ => None,
            })
            .min())
    }

    /// Say again, of what's at each path of an anchor now, what was said of
    /// what was there, where that's changed.
    pub(super) fn carry(&self, sets: &[Link], value: &Link) -> Result<()> {
        let Some(claims) = &self.claims else {
            return Ok(());
        };
        let mut seen = HashSet::new();
        let mut tagged = Vec::new();
        for set in sets {
            let Some(was) = claims.set_value(set)? else {
                continue;
            };
            let mut ahead = vec![(was, value.clone())];
            while let Some((was, now)) = ahead.pop() {
                if was == now || !seen.insert((was.to_bytes(), now.to_bytes())) {
                    continue;
                }
                // What isn't here to read, or is no directory, has no
                // names to compare
                let (Ok(before), Ok(after)) = (crate::export::list(self, &was), crate::export::list(self, &now)) else {
                    continue;
                };
                let before: BTreeMap<Vec<u8>, Link> = before.into_iter().map(|entry| (entry.name, entry.cid)).collect();
                for entry in after {
                    if let Some(was) = before.get(&entry.name).filter(|was| **was != entry.cid) {
                        let tags = self.carry_one(was, &entry.cid)?;
                        if !tags.is_empty() {
                            tagged.push((was.clone(), tags));
                        }
                        ahead.push((was.clone(), entry.cid));
                    }
                }
            }
        }
        if tagged.is_empty() {
            return Ok(());
        }
        // Tags list what has them, so an old version nothing is any more
        // gives them up, or a file would be listed once for each save. In a
        // batch, as the mount commits in, the anchor isn't yet what it's
        // been set to, till that's signed
        self.sign_batch()?;
        let names = self.names_of(tagged.iter().map(|(was, _)| was.multihash()))?;
        for ((was, tags), _) in tagged.iter().zip(names).filter(|(_, names)| !names::may_be_now(names)) {
            for tag in tags {
                self.untag(was, tag)?;
            }
        }
        Ok(())
    }

    /// Say again of what's at a path now what another device said of what
    /// was there before, heard only once it had been saved over: as
    /// setting the anchor would have, had it been heard in time. The signs
    /// looked through are those of other devices after the row `after`, up
    /// to `most` of them. What a machine worked
    /// out, and tags of a file's type, which are worked out again of what
    /// it is now, set nothing going.
    pub fn carry_late(&self, after: Id, most: usize) -> Result<Late> {
        let none = Late { last: after, looked: 0, carried: 0 };
        if self.claims.is_none() {
            return Ok(none);
        }
        let own = self.signer.as_ref().map(|key| key.id().multihash().to_bytes()).unwrap_or_default();
        let conn = self.db.conn();
        let signs: Vec<Id> = conn
            .prepare_cached("SELECT id FROM sign_claims WHERE id > ?1 AND by IS NOT (SELECT id FROM multihashes WHERE multihash = ?2) ORDER BY id LIMIT ?3")?
            .query_map(rusqlite::params![after, own, i64::try_from(most).unwrap_or(i64::MAX)], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let (Some(&last), looked) = (signs.last(), signs.len()) else {
            return Ok(none);
        };
        let mut said: Vec<Vec<u8>> = Vec::new();
        // What an import says of every file it makes, by the thousand, is
        // left out here, never read: a tag's name is its identity
        // multihash's digest, past a code and a length of a byte each
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT m.multihash FROM claim_targets st JOIN claim_keys k ON k.key = st.target
             JOIN claims c ON c.id = k.claim JOIN multihashes m ON m.id = k.key
             LEFT JOIN attr_claims a ON a.id = c.id
             LEFT JOIN group_claims g ON g.id = c.id LEFT JOIN multihashes t ON t.id = g.into_
             WHERE st.claim = ?1 AND (
                 (c.kind = 'attr' AND a.name NOT LIKE 'hk.%')
                 OR (c.kind = 'group' AND CAST(substr(t.multihash, 3) AS TEXT) NOT LIKE 'mime:%' AND CAST(substr(t.multihash, 3) AS TEXT) NOT LIKE 'ext:%')
             )",
        )?;
        for sign in signs {
            said.extend(stmt.query_map([sign], |row| row.get(0))?.collect::<rusqlite::Result<Vec<Vec<u8>>>>()?);
        }
        drop(stmt);
        let mut targets: Vec<Link> = Vec::new();
        for multihash in said {
            let starts = |claim: &Claim| match claim {
                Claim::Attr(attr) => !attr.name().starts_with(Attr::WORKED_OUT),
                Claim::Group(group) => crate::claim::tag_name(group.group()).is_some_and(|tag| !tag.starts_with(crate::tags::sniff::MIME) && !tag.starts_with("ext:")),
                _ => false,
            };
            if let Some(claim) = self.claim_at(super::decode_key("claims", &multihash)?.as_ref())?.filter(starts) {
                for target in claim.target() {
                    if !targets.contains(target) {
                        targets.push(target.clone());
                    }
                }
            }
        }
        let mut carried = 0usize;
        for was in targets {
            let names = self.names_of([was.multihash()])?.pop().unwrap_or_default();
            if names::may_be_now(&names) {
                continue;
            }
            let mut tags = Vec::new();
            for (path, _) in names.iter().filter(|(_, standing)| **standing == names::Standing::Older) {
                let Some(now) = crate::fs::find(self, path).ok().and_then(|found| found.at).filter(|now| *now != was) else {
                    continue;
                };
                tags = self.carry_one(&was, &now)?;
                carried = carried.saturating_add(1);
            }
            // As when it's saved over: an old version gives its tags up
            for tag in &tags {
                self.untag(&was, tag)?;
            }
        }
        Ok(Late { last, looked, carried })
    }

    /// Say of one block what was said of the one it replaces, or of the
    /// anchor it names if it's a mount point now, as a folder made an
    /// anchor is. Returns the tags that one had.
    fn carry_one(&self, was: &Link, now: &Link) -> Result<Vec<Link>> {
        let claims = self.claim_store()?;
        let mut said = self.attrs_of(was.multihash())?;
        said.retain(|name, _| !name.starts_with(Attr::WORKED_OUT));
        let tags = claims.tags(was.multihash())?;
        if said.is_empty() && tags.is_empty() {
            return Ok(tags);
        }
        let anchor = crate::fs::mount_point(self, now).ok().flatten();
        let now = anchor.as_ref().unwrap_or(now);
        let mut already = self.said(now.multihash())?;
        for (name, heads) in said {
            self.carry_attr(now, &heads, &already.remove(&name).unwrap_or_default())?;
        }
        let has = claims.tags(now.multihash())?;
        // What type it is was worked out of what it had in it, and is again
        // of what it has now (`tags::sniff`); `ext:` is of its name
        let typed = |tag: &Link| crate::claim::tag_name(tag).is_some_and(|name| name.starts_with(crate::tags::sniff::MIME));
        for tag in tags.iter().filter(|tag| !has.contains(tag) && !typed(tag)) {
            self.tag(now, tag)?;
        }
        Ok(tags)
    }

    /// Say an attribute of a block as these claims of what it replaces do,
    /// unless something else has been said of it that they don't follow: its
    /// own contents had that, as another file's copied over this one.
    fn carry_attr(&self, now: &Link, heads: &Heads, already: &Heads) -> Result<()> {
        let Some((_, latest)) = heads.first() else {
            return Ok(());
        };
        if already.iter().any(|(_, attr)| attr.target().contains(now) && attr.value() == latest.value()) {
            return Ok(());
        }
        let from = self.followed(heads)?;
        if !already.iter().all(|(cid, _)| from.contains(&cid.to_bytes())) {
            return Ok(());
        }
        let prev = heads.iter().chain(already).map(|(cid, _)| cid.clone()).collect();
        let attr = Attr::new([now.clone()], latest.name(), latest.value().cloned()).ok_or(Error::NoClaims)?.at(latest.said()).after(prev);
        self.put_claim(&Claim::Attr(attr)).map(drop)
    }

    /// These claims and all they follow, by CID.
    fn followed(&self, heads: &Heads) -> Result<HashSet<Vec<u8>>> {
        let claims = self.claim_store()?;
        let mut seen: HashSet<Vec<u8>> = HashSet::new();
        let mut ahead: Vec<Link> = heads.iter().map(|(cid, _)| cid.clone()).collect();
        while let Some(cid) = ahead.pop() {
            if seen.len() >= FURTHEST || !seen.insert(cid.to_bytes()) {
                continue;
            }
            ahead.extend(claims.attr_by(&cid)?.into_iter().flat_map(|attr| attr.prev().to_vec()));
        }
        Ok(seen)
    }
}
