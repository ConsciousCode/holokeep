//! What each holder holds: the blocks a keep's target, or an anchor's
//! history, reaches without passing through another holder, kept as rows
//! so that whether a block's kept, and how many copies it wants, is a
//! lookup and a short climb over holders rather than a walk up the DAG.
//!
//! A holder is a keep's target, or an anchor with a set that counts for
//! someone. Its reach is what it links to, however deep, here or not, short
//! of other holders, which are its edges; from an anchor, from every value
//! it's had. A view of an anchor isn't a holder: a walk goes through it to
//! what the anchor it views has been. The reach is kept up as blocks
//! arrive and claims change, each holder apart; it only grows, as history
//! does, but for a tomb, which walks that holder's afresh.
//!
//! Whether a holder counts, and for whom, is the claims' to say when
//! asked, so a keep's target is walked whether or not a keep of it counts:
//! what a keep holds doesn't hang on which keep. An anchor's history does
//! hang on which sets count, so only those are walked from, and a forged
//! set adds nothing.

use rusqlite::params;

use super::{ClaimStore, Id, LIVE_ANY, Result, in_view};
use crate::cid::CidRef;
use crate::claim::Claim;

/// The holders of the keeps and sets among claims, by the multihash each is
/// known by.
const HELD: &str = "SELECT DISTINCT t.target FROM multihashes m JOIN claim_keys k ON k.key = m.id JOIN claims c ON c.id = k.claim
     JOIN claim_targets t ON t.claim = c.id WHERE m.multihash = ?1 AND c.kind IN ('keep', 'set')";

/// The holders of the keeps and sets that tombs among claims tomb.
const TOMBED: &str = "SELECT DISTINCT t.target FROM multihashes m JOIN claim_keys k ON k.key = m.id JOIN claims tc ON tc.id = k.claim
     JOIN claim_targets tt ON tt.claim = tc.id JOIN claim_keys k2 ON k2.key = tt.target JOIN claims c ON c.id = k2.claim
     JOIN claim_targets t ON t.claim = c.id WHERE m.multihash = ?1 AND tc.kind = 'tomb' AND c.kind IN ('keep', 'set')";

/// Whether the set `s`, the claims row `c`, on `t.target`, counts for
/// someone: signed for a user here or in the mesh, or counting in the view
/// it's for. What an anchor is and was is walked from these.
fn set_counts(c: &str, s: &str, t: &str) -> String {
    let live = LIVE_ANY.replace("FROM users u WHERE", "FROM (SELECT key FROM users UNION SELECT key FROM mesh_users) u WHERE").replace("c.id", &format!("{c}.id"));
    format!("({live} OR ({s}.owner IS NOT NULL AND {}))", in_view(c, s, t, &format!("{s}.owner")))
}

/// Whether `id` is a holder: a keep's target, or an anchor with a set that
/// counts for someone.
fn holder(id: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM claim_targets ht JOIN claims hc ON hc.id = ht.claim WHERE ht.target = {id} AND hc.kind = 'keep')
          OR {})",
        anchor(id)
    )
}

/// Whether `id` is an anchor with a set that counts for someone.
pub(in crate::store) fn anchor(id: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM claim_targets xt JOIN claims ac ON ac.id = xt.claim JOIN set_claims a ON a.id = ac.id
          WHERE xt.target = {id} AND ac.kind = 'set' AND {})",
        set_counts("ac", "a", "xt")
    )
}

impl ClaimStore {
    /// Whether reaches are kept here: in a catalog's own database, which
    /// has the links they're walked by, not a volume's, which only copies
    /// claims.
    fn keeps_reaches(&self) -> Result<bool> {
        if !self.catalog.get() {
            self.catalog.set(self.db.conn().prepare_cached("SELECT 1 FROM sqlite_schema WHERE type = 'view' AND name = 'links'")?.exists([])?);
        }
        Ok(self.catalog.get())
    }

    /// Walk a holder's reach, keeping it: from what it is and was, or from
    /// a block of it that's arrived, or a view in it whose anchor's moved.
    /// What it links to is followed, short of what's in its reach already
    /// and of other holders, which are kept as its edges.
    fn walk_kept(&self, holder_id: Id, from: Option<Id>) -> Result<()> {
        let boundary = holder("down.id");
        let unmarked = |child: &str| format!("NOT EXISTS (SELECT 1 FROM kept_reach r WHERE r.block = {child} AND r.holder = ?1)");
        let step = |join: &str, child: &str| format!("UNION SELECT {child}, 0 FROM {join} WHERE (down.start OR NOT {boundary}) AND {}", unmarked(child));
        let start = if from.is_some() {
            "SELECT ?2, 1".to_owned()
        }
        else {
            format!(
                "SELECT ?1, 1
                 UNION SELECT s.value, 1 FROM claim_targets t JOIN claims c ON c.id = t.claim JOIN set_claims s ON s.id = c.id
                     WHERE t.target = ?1 AND c.kind = 'set' AND {}
                 UNION SELECT value, 1 FROM anchor_history_any_views WHERE anchor = ?1",
                set_counts("c", "s", "t")
            )
        };
        let sql = format!(
            "WITH RECURSIVE down (id, start) AS (
                 {start}
                 {}
                 {}
                 {}
                 {}
                 {}
                 {}
             )
             SELECT id, max(NOT start AND {boundary}) FROM down GROUP BY id",
            step("unixfs_links l JOIN down ON l.node = down.id", "l.target"),
            step("ipld_links l JOIN down ON l.block = down.id", "l.target"),
            step("refs l JOIN down ON l.source = down.id", "l.target"),
            step("claims c0 JOIN down ON c0.claim = down.id JOIN claim_targets l ON l.claim = c0.id", "l.target"),
            step("claims c0 JOIN down ON c0.claim = down.id JOIN group_claims l ON l.id = c0.id", "l.into_"),
            step("anchor_history_any_views l JOIN down ON l.anchor = down.id", "l.value"),
        );
        let conn = self.db.conn();
        let mut stmt = conn.prepare_cached(&sql)?;
        let row = |row: &rusqlite::Row<'_>| Ok((row.get::<_, Id>(0)?, row.get::<_, bool>(1)?));
        let reached: Vec<(Id, bool)> = match from {
            Some(from) => stmt.query_map(params![holder_id, from], row)?.collect::<rusqlite::Result<_>>()?,
            None => stmt.query_map([holder_id], row)?.collect::<rusqlite::Result<_>>()?,
        };
        let mut reach = conn.prepare_cached("INSERT OR IGNORE INTO kept_reach (block, holder) VALUES (?1, ?2)")?;
        let mut edge = conn.prepare_cached("INSERT OR IGNORE INTO kept_edges (holder, child) VALUES (?1, ?2)")?;
        for (block, boundary) in reached {
            if boundary && block != holder_id {
                edge.execute([holder_id, block])?;
            }
            else {
                reach.execute([block, holder_id])?;
            }
        }
        Ok(())
    }

    /// Whether something is a holder, so has a reach to walk.
    fn is_holder(&self, id: Id) -> Result<bool> {
        Ok(self.db.conn().prepare_cached(&format!("SELECT {}", holder("?1")))?.query_row([id], |row| row.get(0))?)
    }

    /// A holder's new, or may have grown: what holds it now stops at it,
    /// and its reach is walked from what it is and was, then through each
    /// view of it others reach.
    fn holder_grew(&self, id: Id) -> Result<()> {
        if !self.is_holder(id)? {
            return Ok(());
        }
        self.became_holder(id)?;
        self.walk_kept(id, None)?;
        let views: Vec<Id> = self.db.conn()
            .prepare_cached("SELECT view FROM anchor_views WHERE anchor = ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for view in views {
            self.kept_arrived(view)?;
        }
        Ok(())
    }

    /// Holders that reached through something now a holder itself stop at
    /// it: one that's no block, an anchor, is only an edge now; through a
    /// block, a keep's target, what they reached is walked afresh.
    fn became_holder(&self, id: Id) -> Result<()> {
        let reaching: Vec<Id> = self.db.conn()
            .prepare_cached("SELECT holder FROM kept_reach WHERE block = ?1 AND holder != ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if reaching.is_empty() {
            return Ok(());
        }
        let block = self.db.conn().prepare_cached("SELECT 1 FROM blocks WHERE block = ?1")?.exists([id])?;
        for holder_id in reaching {
            if block {
                self.walk_kept_afresh(holder_id)?;
            }
            else {
                self.db.conn().prepare_cached("DELETE FROM kept_reach WHERE block = ?1 AND holder = ?2")?.execute([id, holder_id])?;
                self.db.conn().prepare_cached("INSERT OR IGNORE INTO kept_edges (holder, child) VALUES (?1, ?2)")?.execute([holder_id, id])?;
            }
        }
        Ok(())
    }

    /// Walk a holder's reach afresh, as a tomb may have taken from it; if
    /// it's no holder now, those it was an edge of reach through it.
    fn walk_kept_afresh(&self, id: Id) -> Result<()> {
        let conn = self.db.conn();
        conn.prepare_cached("DELETE FROM kept_reach WHERE holder = ?1")?.execute([id])?;
        conn.prepare_cached("DELETE FROM kept_edges WHERE holder = ?1")?.execute([id])?;
        if self.is_holder(id)? {
            return self.walk_kept(id, None);
        }
        let parents: Vec<Id> = conn
            .prepare_cached("SELECT holder FROM kept_edges WHERE child = ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        conn.prepare_cached("DELETE FROM kept_edges WHERE child = ?1")?.execute([id])?;
        for parent in parents {
            self.walk_kept(parent, Some(id))?;
        }
        Ok(())
    }

    /// A block's arrived, or a view's anchor has moved: what it links to is
    /// in the reach of each holder it's in.
    pub(super) fn kept_arrived(&self, block: Id) -> Result<()> {
        if !self.keeps_reaches()? {
            return Ok(());
        }
        let holders: Vec<Id> = self.db.conn()
            .prepare_cached("SELECT holder FROM kept_reach WHERE block = ?1")?
            .query_map([block], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for holder_id in holders {
            self.walk_kept(holder_id, Some(block))?;
        }
        Ok(())
    }

    /// Walk every holder's reach afresh, keep or not: when who's
    /// authorized changes, which changes which sets count, and once, for
    /// repos made before reaches were kept.
    pub(in crate::store) fn rebuild_kept(&self) -> Result<()> {
        if !self.keeps_reaches()? {
            return Ok(());
        }
        self.db.conn().execute_batch("DELETE FROM kept_edges; DELETE FROM kept_reach;")?;
        let targets: Vec<Id> = self.db.conn()
            .prepare_cached("SELECT DISTINCT t.target FROM claims c JOIN claim_targets t ON t.claim = c.id WHERE c.kind IN ('keep', 'set')")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for target in targets {
            if self.is_holder(target)? {
                self.walk_kept(target, None)?;
            }
        }
        Ok(())
    }

    /// Walk each holder that has no reach: a keep's target, or an anchor
    /// whose sets count, never walked, or walked when it was no holder, as
    /// when what made it one arrived in an order no change caught. A
    /// holder's reach always holds the holder itself, so one without is
    /// found by that alone. Returns how many were walked.
    pub(in crate::store) fn walk_missed_holders(&self) -> Result<usize> {
        if !self.keeps_reaches()? {
            return Ok(0);
        }
        let unwalked: Vec<Id> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT t.target FROM claims c JOIN claim_targets t ON t.claim = c.id
                 WHERE c.kind IN ('keep', 'set') AND NOT EXISTS (SELECT 1 FROM kept_reach r WHERE r.block = t.target AND r.holder = t.target)",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut walked = 0usize;
        for id in unwalked {
            if self.is_holder(id)? {
                self.holder_grew(id)?;
                walked = walked.saturating_add(1);
            }
        }
        Ok(walked)
    }

    /// Keep reaches up with a claim just put, or taken away: a keep or set
    /// makes its targets holders or grows them, and a sign of one may; a
    /// tomb of one, or a sign of such a tomb, as a tomb counts once it's
    /// signed, may take from them, so they're walked afresh, as they are
    /// when a claim that grew them goes. Who's authorized changing,
    /// everything is.
    pub(super) fn kept_changed(&self, claim: &Claim, authorizing: bool, removed: bool) -> Result<()> {
        if !self.keeps_reaches()? {
            return Ok(());
        }
        if authorizing {
            return self.rebuild_kept();
        }
        let of = |sql: &str| -> Result<Vec<Id>> {
            let mut stmt = self.db.conn().prepare_cached(sql)?;
            let mut ids = Vec::new();
            for target in claim.target() {
                ids.extend(stmt.query_map([target.multihash().to_bytes()], |row| row.get::<_, Id>(0))?.collect::<rusqlite::Result<Vec<_>>>()?);
            }
            Ok(ids)
        };
        let (grown, shrunk) = match claim {
            Claim::Keep(_) | Claim::Set(_) => {
                let ids: Vec<Id> = claim.target().iter().map(|link| self.db.lookup(link.multihash())).collect::<Result<Vec<_>>>()?.into_iter().flatten().collect();
                if removed { (Vec::new(), ids) } else { (ids, Vec::new()) }
            },
            Claim::Tomb(_) => if removed { (of(HELD)?, Vec::new()) } else { (Vec::new(), of(HELD)?) },
            Claim::Sign(_) => if removed { (of(TOMBED)?, of(HELD)?) } else { (of(HELD)?, of(TOMBED)?) },
            _ => return Ok(()),
        };
        for id in sorted(shrunk) {
            self.walk_kept_afresh(id)?;
        }
        for id in sorted(grown) {
            self.holder_grew(id)?;
        }
        Ok(())
    }
}

fn sorted(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort_unstable();
    ids.dedup();
    ids
}
