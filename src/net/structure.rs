//! Telling holders of what links to what they hold:
//! `/holokeep/notices/1.0.0`.
//!
//! A node makes a best effort to know every backreference to the blocks it
//! holds, tags included, which takes hearing of structure written on other
//! nodes. So a node notices structure (UnixFS nodes, IPLD, claims, which
//! are small) to members, each block with the multihashes it links to, and
//! a member wants what it doesn't have and links to something it holds;
//! what's wanted is pushed, as copies are. There are three triggers:
//!
//! - Structure arriving in the catalog, written here or sent from
//!   elsewhere, is noticed to each member in turn, from a cursor over the
//!   generations the catalog's database stamps, one for each member: a
//!   member which was away hears of what it missed when it's back, and a
//!   new one hears of everything. A cursor moves on only once the member's
//!   answered and every push of what it wanted is too: one lost to a
//!   dropped connection is noticed again.
//! - A block sent to a member, as a copy or fetched, takes the structure
//!   linking to it along, noticed to that member, each with only what it
//!   links to among what the member took and the rest of the notice: a
//!   signature over a whole import's claims links to hundreds of
//!   thousands, and the member would want it for any one. That too is
//!   noticed again if it or a push of it's lost, while the node runs.
//! - A node asks, once a day, what links to what it holds that nothing it
//!   knows of keeps (`Node::ask_what_links`), with an advert saying so. A
//!   notice sent with a block is lost if this node's stopped before it's
//!   settled, which would leave the block held but unaccounted for: after
//!   the grace period its holder denies having it, and its copy isn't
//!   counted.
//!
//! - A few blocks a minute, so as to come round to every one here in a
//!   `ttl`, a node says to members in a few bytes each which claims stand
//!   on them (`Node::compare_some`). A member holding it which has heard otherwise says so, and
//!   each notices the other of the claims on it (`notices_of_claims`). So
//!   one that went missing, however it did, is had within a `ttl`. Other
//!   structure's left to the asking above, which sees to it once it matters.
//!
//! Whichever it is, it's one hop: structure linking to what a member holds, not
//! what links to that in turn.

use std::str::FromStr;

use libp2p::{PeerId, StreamProtocol};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use sha2::Digest as _;

use crate::block::Block;
use crate::cid::{BaseCid, Cid, CidRef};
use crate::model::Link;
use crate::multihash::Multihash;
use crate::store::{BlockIndex, Catalog, Db, Key, RefIndex};

use super::durability::Push;
use super::mesh::Result;

pub const PROTOCOL: StreamProtocol = StreamProtocol::new("/holokeep/notices/1.0.0");

/// How many bytes say what's said of a block: enough that two machines
/// which have heard differently won't agree by chance.
const SAID: usize = 8;

/// The most blocks in one notice.
pub const BATCH: usize = 256;

/// Structure, as (CID, the multihashes it links to).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Notice {
    blocks: Vec<(ByteBuf, Vec<ByteBuf>)>,
    /// Whose structure this is, as `Want`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<ByteBuf>,
    /// Whether it's from a machine that doesn't host the user, of the
    /// claims shared with them: all wanted that aren't here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    guest: bool,
    /// Which of them every member wants, whatever it holds: claims of
    /// what's public, so any member can serve it, fetching it if need be.
    /// Left out by older builds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    everyone: Vec<ByteBuf>,
}

super::hosts::for_user!(Notice);

impl Notice {
    /// As noticed to a machine hosting a guest.
    #[must_use]
    pub const fn guest(mut self) -> Self {
        self.guest = true;
        self
    }

    pub const fn is_guest(&self) -> bool {
        self.guest
    }

    /// The CIDs it notices.
    pub fn cids(&self) -> Vec<Vec<u8>> {
        self.blocks.iter().map(|(cid, _)| cid.to_vec()).collect()
    }

    pub const fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

/// The CIDs of what's wanted of a notice, or that it couldn't be placed.
///
/// A notice can't be placed when whose it is isn't known here yet, as
/// when a notice for a guest comes before the grants that make them one:
/// it's to be noticed again, not taken for wanting nothing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Wants {
    want: Vec<ByteBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unplaced: bool,
}

impl Wants {
    /// A notice couldn't be placed here.
    pub const fn unplaced() -> Self {
        Self { want: Vec::new(), unplaced: true }
    }

    pub const fn is_unplaced(&self) -> bool {
        self.unplaced
    }
}

/// Notices of structure, with what each links to, in batches. Structure
/// which can't be read here is left out.
pub fn notices(catalog: &Catalog, structure: &[Link]) -> Result<Vec<Notice>> {
    let mut notices = Vec::new();
    let mut notice = Notice::default();
    for cid in structure {
        if !catalog.visible(cid.multihash())? {
            continue;
        }
        let Ok(Some(block)) = catalog.get_block(cid) else {
            continue;
        };
        // A signature's about what it signs, not the key or the chain it
        // continues: those would draw every signature to any holder of one
        let links = match crate::claim::Claim::parse(block.data()) {
            Some(crate::claim::Claim::Sign(sign)) => sign.signs().to_vec(),
            Some(crate::claim::Claim::Public(public)) => {
                notice.everyone.push(ByteBuf::from(cid.to_bytes()));
                public.target().to_vec()
            },
            _ => crate::links::links(cid.codec(), block.data()).unwrap_or_default(),
        };
        if links.is_empty() {
            continue;
        }
        let targets = links.iter().map(|link| ByteBuf::from(link.multihash().to_bytes())).collect();
        notice.blocks.push((ByteBuf::from(cid.to_bytes()), targets));
        if notice.blocks.len() >= BATCH {
            notices.push(std::mem::take(&mut notice));
        }
    }
    if !notice.is_empty() {
        notices.push(notice);
    }
    Ok(notices)
}

/// Notices of the structure `backrefs_via` found, in batches.
///
/// Each block goes with what it was found by as all it links to: a
/// claim's backrefs are only to its targets, so for a signature that's
/// what it signs. The blocks aren't read: a signature can sign hundreds
/// of thousands of claims.
pub fn notices_via(catalog: &Catalog, structure: &[Via]) -> Result<Vec<Notice>> {
    let mut notices = Vec::new();
    let mut notice = Notice::default();
    for (cid, via) in structure {
        let kind = match crate::claim::dissolved(cid) {
            Some(claim) => Some(claim.kind().to_owned()),
            None => catalog.claims().map(|claims| claims.kind(cid.multihash())).transpose()?.flatten(),
        };
        if via.is_empty() {
            continue;
        }
        if kind.as_deref() == Some("public") {
            notice.everyone.push(ByteBuf::from(cid.to_bytes()));
        }
        notice.blocks.push((ByteBuf::from(cid.to_bytes()), via.iter().map(|key| ByteBuf::from(key.to_bytes())).collect()));
        if notice.blocks.len() >= BATCH {
            notices.push(std::mem::take(&mut notice));
        }
    }
    if !notice.is_empty() {
        notices.push(notice);
    }
    Ok(notices)
}

/// Which claims stand on a block here, in a few bytes: the same on every
/// machine of its user's that's heard the same of it.
pub fn said_of(catalog: &Catalog, key: Key<'_>) -> Result<ByteBuf> {
    let mut hash = sha2::Sha256::new();
    for claim in catalog.claims().map(|claims| claims.standing(key)).transpose()?.unwrap_or_default() {
        hash.update(claim);
    }
    Ok(ByteBuf::from(hash.finalize().into_iter().take(SAID).collect::<Vec<u8>>()))
}

/// Notices of the claims on these blocks, and those about them, in
/// batches: what one machine's heard, to one which has heard otherwise.
///
/// A claim that's retracted isn't noticed, only its tomb is, which the
/// other wants if it holds the claim still: it may have let go of both.
/// Reports that a block's lost aren't either, nor are the nodes linking to
/// it.
pub fn notices_of_claims<'a>(catalog: &Catalog, keys: impl IntoIterator<Item = &'a [u8]>) -> Result<Vec<Notice>> {
    let Some(claims) = catalog.claims() else {
        return Ok(Vec::new());
    };
    let mut said = Vec::new();
    for (cid, via) in backrefs_via(catalog, keys)? {
        let gone = match claims.row_of(cid.multihash())? {
            Some((_, kind)) => kind == "lost" || claims.retracted(&cid)?,
            None => true,
        };
        if !gone {
            said.push((cid, via));
        }
    }
    notices_via(catalog, &said)
}

/// The structure here linking to any of these blocks, with the claims
/// about any claims among it, however deep.
///
/// A claim goes with its signatures and its tombs, and theirs, since
/// without them it's not what it says.
pub fn backrefs<'a>(catalog: &Catalog, keys: impl IntoIterator<Item = &'a [u8]>) -> Result<Vec<Link>> {
    Ok(backrefs_via(catalog, keys)?.into_iter().map(|(cid, _)| cid).collect())
}

/// A block of structure, with the multihashes it was found by.
pub type Via = (Link, Vec<Multihash<Vec<u8>>>);

/// The structure `backrefs` finds, each with the multihashes among the
/// keys and the rest of it that it was found by.
pub fn backrefs_via<'a>(catalog: &Catalog, keys: impl IntoIterator<Item = &'a [u8]>) -> Result<Vec<Via>> {
    // Each source met, with where it is in `structure`, if it's there
    let mut met: std::collections::BTreeMap<Vec<u8>, Option<usize>> = std::collections::BTreeMap::new();
    let mut structure: Vec<Via> = Vec::new();
    let mut pending: Vec<Multihash<Vec<u8>>> = keys.into_iter().filter_map(|key| Multihash::decode(key).ok()).collect();
    let mut first = true;
    while !pending.is_empty() {
        let mut claims = Vec::new();
        for key in pending {
            for source in catalog.backrefs(key.as_ref())? {
                let bytes = source.to_bytes();
                let at = if let Some(at) = met.get(&bytes) {
                    *at
                } else {
                    let at = linking(catalog, source.as_ref(), first)?.map(|(cid, claim)| {
                        claims.extend(claim);
                        structure.push((cid, Vec::new()));
                        structure.len().saturating_sub(1)
                    });
                    met.insert(bytes, at);
                    at
                };
                if let Some((_, via)) = at.and_then(|at| structure.get_mut(at)) {
                    via.push(key.clone());
                }
            }
        }
        pending = claims;
        first = false;
    }
    Ok(structure)
}

/// A block of structure, with its multihash if it's a claim.
type Linking = (Link, Option<Multihash<Vec<u8>>>);

/// A block linking to what `backrefs` is walking from, if it's held here,
/// to be seen, and structure the walk takes, with its multihash to walk
/// from next if it's a claim: past the first step, only claims are.
fn linking(catalog: &Catalog, source: Key<'_>, first: bool) -> Result<Option<Linking>> {
    let Some(cid) = catalog.cid_of(source)? else {
        return Ok(None);
    };
    if !catalog.holds(&cid)? || !catalog.visible(cid.multihash())? {
        return Ok(None);
    }
    if !is_claim(catalog, &cid)? {
        return Ok(first.then_some((cid, None)));
    }
    let key = Multihash::<Vec<u8>>::decode(&cid.multihash().to_bytes()).map_err(|e| super::mesh::Error::Invalid(format!("{e:?}")))?;
    Ok(Some((cid, Some(key))))
}

/// Whether a block here is a claim.
fn is_claim(catalog: &Catalog, cid: &Link) -> Result<bool> {
    if crate::claim::dissolved(cid).is_some() {
        return Ok(true);
    }
    Ok(match catalog.claims() {
        Some(claims) => claims.has(cid.multihash())?,
        None => false,
    })
}

/// Want what's noticed which isn't here and links to something that is,
/// or to something else wanted of the same notice: a keep noticed with
/// what it keeps, before that's here, goes with it.
pub fn answer(catalog: &Catalog, notice: &Notice) -> Result<Wants> {
    let mut candidates = Vec::new();
    for (cid, targets) in &notice.blocks {
        let Ok(link) = Link::decode(cid) else {
            continue;
        };
        if catalog.holds(&link)? {
            continue;
        }
        let targets: Vec<Multihash<Vec<u8>>> = targets.iter().filter_map(|target| Multihash::decode(target).ok()).collect();
        candidates.push((cid, link.multihash().to_bytes(), targets));
    }
    let mut wanted = std::collections::BTreeSet::new();
    let mut want = Vec::new();
    // What every member wants, whatever it holds
    for (cid, key, _) in &candidates {
        if notice.everyone.iter().any(|everyone| everyone.as_slice() == cid.as_slice()) && wanted.insert(key.clone()) {
            want.push((*cid).clone());
        }
    }
    loop {
        let before = want.len();
        for (cid, key, targets) in &candidates {
            if wanted.contains(key) {
                continue;
            }
            for target in targets {
                if wanted.contains(&target.to_bytes()) || held(catalog, target)? {
                    wanted.insert(key.clone());
                    want.push((*cid).clone());
                    break;
                }
            }
        }
        if want.len() == before {
            return Ok(Wants { want, unplaced: false });
        }
    }
}

/// Whether a block's here to link to: an identity block only if it's a
/// dissolved claim held here, since otherwise it's no one's in particular.
fn held(catalog: &Catalog, key: &Multihash<Vec<u8>>) -> Result<bool> {
    if key.code() == crate::block::IDENTITY {
        return match catalog.cid_of(key.as_ref())? {
            Some(cid) => Ok(catalog.holds(&cid)?),
            None => Ok(false),
        };
    }
    Ok(catalog.has(key.as_ref())?)
}

/// Want what a guest's notice says that isn't here: it's what's shared with
/// them, so there's nothing here for it to link to.
pub fn answer_guest(catalog: &Catalog, notice: &Notice) -> Result<Wants> {
    let mut want = Vec::new();
    for (cid, _) in &notice.blocks {
        if let Ok(link) = Link::decode(cid)
            && !catalog.holds(&link)?
        {
            want.push(cid.clone());
        }
    }
    Ok(Wants { want, unplaced: false })
}

/// Pushes of what a guest's machine wants, of what they may see here.
pub fn guest_pushes(catalog: &Catalog, wants: &Wants) -> Result<Vec<Push>> {
    let mut blocks: Vec<Block> = Vec::new();
    for cid in &wants.want {
        if let Ok(link) = Link::decode(cid)
            && catalog.visible(link.multihash())?
            && let Ok(Some(block)) = catalog.get_block(&link)
        {
            blocks.push(block);
        }
    }
    Ok(Push::batches(catalog, blocks)?.into_iter().map(Push::guest).collect())
}

/// Pushes of what a member wants, of what's here.
pub fn pushes(catalog: &Catalog, wants: &Wants) -> Result<Vec<Push>> {
    let mut blocks: Vec<Block> = Vec::new();
    for cid in &wants.want {
        if let Ok(link) = Link::decode(cid)
            && let Ok(Some(block)) = catalog.get_block(&link)
        {
            blocks.push(block);
        }
    }
    Push::batches(catalog, blocks)
}

/// How far through the catalog's generations each member of a mesh's
/// been noticed.
///
/// A member of the main mesh is known by its peer ID, of another by the
/// mesh's name, a slash, and its peer ID, since one peer may be in several.
pub struct Cursors {
    db: Db,
    prefix: String,
}

impl Cursors {
    pub fn open(db: Db, mesh: &str) -> Result<Self> {
        db.conn().execute_batch(
            "-- How far through the generations of the catalog's database each
             -- member's been noticed of the structure which arrived.
             CREATE TABLE IF NOT EXISTS notice_cursors (
                 peer TEXT PRIMARY KEY,
                 generation INTEGER NOT NULL
             );",
        )?;
        let prefix = if mesh == super::mesh::MAIN { String::new() } else { format!("{mesh}/") };
        Ok(Self { db, prefix })
    }

    /// A cursor's name: the peer's, for the node's own account, and with
    /// `#` and the uid for another account it serves.
    fn name(&self, peer: &PeerId, account: Option<u32>) -> String {
        account.map_or_else(|| format!("{}{peer}", self.prefix), |uid| format!("{}{peer}#{uid}", self.prefix))
    }

    /// How far a member's been noticed for the node's own account, or
    /// another it serves.
    pub fn get(&self, peer: &PeerId, account: Option<u32>) -> Result<i64> {
        Ok(self.db.conn()
            .prepare_cached("SELECT generation FROM notice_cursors WHERE peer = ?1")?
            .query_row([self.name(peer, account)], |row| row.get(0))
            .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(0) } else { Err(e) })?)
    }

    pub fn set(&self, peer: &PeerId, account: Option<u32>, generation: i64) -> Result<()> {
        self.db.conn()
            .prepare_cached("INSERT OR REPLACE INTO notice_cursors (peer, generation) VALUES (?1, ?2)")?
            .execute(params![self.name(peer, account), generation])?;
        Ok(())
    }

    /// Every member with a cursor, and where it is.
    pub fn list(&self) -> Result<Vec<(PeerId, i64)>> {
        let mut stmt = self.db.conn().prepare_cached("SELECT peer, generation FROM notice_cursors ORDER BY peer")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
        let mut cursors = Vec::new();
        for row in rows {
            let (peer, generation): (String, i64) = row?;
            let Some(peer) = peer.strip_prefix(&self.prefix).filter(|peer| !peer.contains('/')) else {
                continue;
            };
            if let Ok(peer) = PeerId::from_str(peer) {
                cursors.push((peer, generation));
            }
        }
        Ok(cursors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer from an older build, which can't say it couldn't place a
    /// notice, reads as placed; and what's placed is written as it was, so
    /// an older build reads it too.
    #[test]
    fn whether_a_notice_was_placed_reads_and_writes_as_older_builds_do() {
        #[derive(Serialize, Deserialize)]
        struct Older {
            want: Vec<ByteBuf>,
        }
        let older = serde_ipld_dagcbor::to_vec(&Older { want: vec![ByteBuf::from(vec![1])] }).expect("cbor");
        let read: Wants = serde_ipld_dagcbor::from_slice(&older).expect("read");
        assert!(!read.is_unplaced());
        let placed = serde_ipld_dagcbor::to_vec(&Wants { want: Vec::new(), unplaced: false }).expect("cbor");
        assert_eq!(placed, serde_ipld_dagcbor::to_vec(&Older { want: Vec::new() }).expect("cbor"));
        let unplaced: Wants = serde_ipld_dagcbor::from_slice(&serde_ipld_dagcbor::to_vec(&Wants::unplaced()).expect("cbor")).expect("read");
        assert!(unplaced.is_unplaced());
    }

    /// A user's first event reaches every member, holding nothing of the
    /// user's yet, as a certificate does: it links to a key, which as an
    /// identity CID is anyone's to link to.
    #[test]
    fn every_member_wants_a_users_first_event() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut ours, theirs) = (Catalog::open_repo(&dir.path().join("ours")).expect("open"), Catalog::open_repo(&dir.path().join("theirs")).expect("open"));
        ours.batch(|repo| repo.found_user(b"pass", crate::keys::Cost::NONE)).expect("found");
        let committed = crate::claim::Claim::User(ours.first().expect("first").expect("a first event")).cid();
        let noticed = notices(&ours, std::slice::from_ref(&committed)).expect("notices");
        let wanted: Vec<Vec<u8>> = noticed.iter().flat_map(|notice| answer(&theirs, notice).expect("answer").want).map(|cid| cid.to_vec()).collect();
        assert_eq!(wanted, vec![committed.to_bytes()]);
    }

    /// What links to what a member took is noticed with only that among
    /// what it links to: a signature over many tags isn't read and sent
    /// whole for one, yet the member still wants the tag and the
    /// signature both.
    #[test]
    fn whats_noticed_of_what_was_taken_links_only_to_that() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut ours, theirs) = (Catalog::open_repo(&dir.path().join("ours")).expect("open"), Catalog::open_repo(&dir.path().join("theirs")).expect("open"));
        ours.batch(|repo| repo.found_user(b"pass", crate::keys::Cost::NONE)).expect("found");
        let blocks: Vec<Block> = [&b"taken"[..], b"not taken", b"a tag"].iter().map(|data| Block::hash(crate::cid::Cidv1Spec::default(), (*data).into())).collect();
        for block in &blocks {
            ours.put_block(block, crate::cid::CidVersion::V1).expect("put");
        }
        let [taken, other, tag] = [0, 1, 2].map(|i| crate::cid::AnyCid::V1(blocks.get(i).expect("block").cid().clone()));
        theirs.put_block(blocks.first().expect("taken"), crate::cid::CidVersion::V1).expect("put");
        let (tagged, also) = ours.batch(|repo| Ok::<_, crate::store::Error>((repo.tag(&taken, &tag)?, repo.tag(&other, &tag)?))).expect("tag");
        let linking = backrefs_via(&ours, [taken.multihash().to_bytes().as_slice()]).expect("backrefs");
        let found: Vec<&Link> = linking.iter().map(|(cid, _)| cid).collect();
        assert!(found.contains(&&tagged) && !found.contains(&&also), "the tag on what was taken, not the other");
        let noticed = notices_via(&ours, &linking).expect("notices");
        let also = ByteBuf::from(also.multihash().to_bytes());
        assert!(!noticed.iter().flat_map(|notice| &notice.blocks).flat_map(|(_, targets)| targets).any(|target| *target == also), "the signature, with only the tag it's found by");
        let wanted: Vec<Vec<u8>> = noticed.iter().flat_map(|notice| answer(&theirs, notice).expect("answer").want).map(|cid| cid.to_vec()).collect();
        assert_eq!(wanted.len(), 2, "the tag and its signature");
        assert!(wanted.contains(&tagged.to_bytes()));
    }
}
