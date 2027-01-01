//! A store specialized for claims, keeping each as rows rather than bytes:
//! a tag is a row, not a blob. So far `Group` claims, which are tags,
//! `Keep`s, and `Tomb`s, which retract them.
//!
//! A claim is admitted only if it's exactly a claim in canonical form (see
//! `claim::Claim::parse`); anything else that's dag-cbor belongs to the
//! IPLD store. Links are rows by interned multihash, as everywhere, with
//! their CID prefixes kept to manifest them, so the rows double as a
//! `RefIndex` and as an index of tags.
//!
//! A dissolved claim (see `claim`) is rows with no multihash of its own:
//! its CID is its bytes, so it's found by what it says. A precipitated one
//! is rows under its multihash, like any block.
//!
//! A claim counts unless a tomb that counts targets it. Once the database
//! has a user, a claim counts only if it's signed, by a `sign` claim,
//! with a key the user has authorized: its root key, or a key a `device`
//! claim certifies, signed by the root and not tombed by a tomb the root
//! signed. A database with no user, such as a test's, takes every claim
//! at its word. Tombed claims keep their rows, dissolved or not, since
//! the tomb may not count for long: its signer can be revoked. Collection
//! lets them go after its grace period, as it does any claim with nothing
//! left to say (see `Catalog::can_collect`).

use rusqlite::{OptionalExtension, params};

use crate::block::{Block, IDENTITY};
use crate::cid::{BaseCid, Cid, CidRef, Cidv1, DAG_CBOR_CODEC};
use crate::claim::{Claim, Group, Keep, Set, Tomb};
use super::decode_key;
use crate::model::Link;
use crate::multihash::Multihash;

use super::{BlockIndex, BlockSource, BlockStore, Db, Error, Id, Key, Put, RefIndex, Result, Store, query_keys, split_cid};

mod attrs;
mod derives;
pub(super) mod kept;

pub(super) const NAME: &str = "claims";

/// A key's CID prefix: CIDv1, `libp2p-key`.
const KEY_PREFIX: [u8; 2] = [0x01, 0x72];

/// Whether a claims row, by its alias, is signed by a key the user `u`
/// has authorized.
macro_rules! signed_for {
    ($alias:literal) => {
        concat!(
            "EXISTS (
                SELECT 1 FROM claim_keys sk JOIN claim_targets st ON st.target = sk.key
                JOIN sign_claims sg ON sg.id = st.claim JOIN authorized au ON au.key = sg.by AND au.user = u.key
                WHERE sk.claim = ", $alias, ".id)"
        )
    };
}

/// Whether the claims row `c` counts for one of the users the condition
/// on `u` allows: one of their keys signed it and none signed a tomb of
/// it. With no users, every claim counts that no tomb targets.
macro_rules! live {
    ($users:literal) => {
        concat!(
            "(CASE WHEN NOT EXISTS (SELECT 1 FROM users) THEN NOT EXISTS (
                 SELECT 1 FROM claim_keys tk JOIN claim_targets x ON x.target = tk.key JOIN claims k ON k.id = x.claim
                 WHERE tk.claim = c.id AND k.kind = 'tomb')
             ELSE EXISTS (SELECT 1 FROM users u WHERE ", $users, " AND ", signed_for!("c"), " AND NOT EXISTS (
                 SELECT 1 FROM claim_keys tk JOIN claim_targets x ON x.target = tk.key JOIN claims k ON k.id = x.claim
                 WHERE tk.claim = c.id AND k.kind = 'tomb' AND ", signed_for!("k"), ")) END)"
        )
    };
}

/// The acting user's id, by `acting_user()`, the multihash its catalog
/// set: NULL when it acts for everyone.
macro_rules! acting {
    () => {
        "(SELECT id FROM multihashes WHERE multihash = acting_user())"
    };
}

/// Whether the claims row `c` counts for the acting user, or for anyone
/// when it acts for everyone: what it sees.
pub(super) const LIVE: &str = live!("(acting_user() IS NULL OR u.key = (SELECT id FROM multihashes WHERE multihash = acting_user()))");

/// Whether the claims row `c` counts for anyone: what collecting must
/// respect, whoever's acting.
pub(super) const LIVE_ANY: &str = live!("1");

/// Whether the claims row `c` counts for any user but the acting one.
pub(super) const LIVE_OTHERS: &str = live!("u.key IS NOT (SELECT id FROM multihashes WHERE multihash = acting_user())");

/// What `ClaimStore::same_as` asks, of a multihash (`?1`), its prefix
/// (`?2`) and a lens (`?3`). `CROSS JOIN` holds the planner to the order
/// written: left to itself, it reads every multihash to find the few the
/// class names.
pub(super) fn same_as_sql() -> String {
    format!(
        "WITH RECURSIVE class (target, prefix) AS (
             SELECT id, ?2 FROM multihashes WHERE multihash = ?1
             UNION SELECT t2.target, t2.prefix FROM class
             JOIN claim_targets t ON t.target = class.target AND t.prefix = class.prefix
             JOIN claims c ON c.id = t.claim JOIN same_claims s ON s.id = c.id
             JOIN claim_targets t2 ON t2.claim = c.id
             WHERE c.kind = 'same' AND s.lens IS ?3 AND {LIVE}
         )
         SELECT class.prefix, m.multihash FROM class CROSS JOIN multihashes m ON m.id = class.target
         ORDER BY m.multihash, class.prefix"
    )
}

/// How `find_dissolved` finds a dissolved claim of each kind: from its
/// target, as `CROSS JOIN` holds the planner to. Left to itself, it went
/// by `claim IS NULL`, so through every dissolved claim, a lost report
/// among them for each block reported, for each one a member's notice
/// named.
pub(super) const DISSOLVED_GROUP: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN group_claims g ON g.id = c.id
     WHERE c.claim IS NULL AND g.into_ = ?1 AND g.into_prefix = ?2 AND t.target = ?3 AND t.prefix = ?4
         AND coalesce((SELECT n FROM group_n k WHERE k.claim = c.id), 0) = ?5";

pub(super) const DISSOLVED_SET: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN set_claims s ON s.id = c.id
     WHERE c.claim IS NULL AND s.value = ?1 AND s.value_prefix = ?2 AND s.at = ?3 AND t.target = ?4 AND t.prefix = ?5
         AND s.after = ?6 AND s.owner IS ?7";

pub(super) const DISSOLVED_LOST: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN lost_claims l ON l.id = c.id
     WHERE c.claim IS NULL AND t.target = ?1 AND t.prefix = ?2 AND l.at = ?3";

pub(super) const DISSOLVED_NAME: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN name_claims n ON n.id = c.id
     WHERE c.claim IS NULL AND t.target = ?1 AND t.prefix = ?2 AND n.name = ?3 AND n.n = ?4";

pub(super) const DISSOLVED_PUBLIC: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN public_claims p ON p.id = c.id
     WHERE c.claim IS NULL AND t.target = ?1 AND t.prefix = ?2 AND p.mode = ?3 AND p.n = ?4";

pub(super) const DISSOLVED_ATTR: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN attr_claims a ON a.id = c.id
     WHERE c.claim IS NULL AND t.target = ?1 AND t.prefix = ?2 AND a.data = ?3";

pub(super) const DISSOLVED_DERIVE: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim CROSS JOIN derive_claims d ON d.id = c.id
     WHERE c.claim IS NULL AND t.target = ?1 AND t.prefix = ?2 AND d.data = ?3";

pub(super) const DISSOLVED_OTHER: &str =
    "SELECT c.id FROM claim_targets t CROSS JOIN claims c ON c.id = t.claim
     WHERE c.claim IS NULL AND c.kind = ?3 AND t.target = ?1 AND t.prefix = ?2
         AND coalesce((SELECT n FROM keep_n k WHERE k.claim = c.id), 0) = ?4
         AND coalesce((SELECT copies FROM keep_copies k WHERE k.claim = c.id), 0) = ?5";

/// What `ClaimStore::lost_since` asks, after a lost claim (`?1`), at most
/// so many (`?2`): from the lost claims in order, as `CROSS JOIN` holds
/// the planner to, or it reads the targets of every claim after the
/// cursor, of whatever kind, and sorts them.
pub(super) fn lost_since_sql() -> String {
    "SELECT l.id, m.multihash FROM lost_claims l
     CROSS JOIN claim_targets t ON t.claim = l.id CROSS JOIN multihashes m ON m.id = t.target
     WHERE l.id > ?1 ORDER BY l.id LIMIT ?2"
        .to_owned()
}

/// What `ClaimStore::served_by` asks: every anchor a serve claim is of.
pub(super) const SERVED: &str = "SELECT DISTINCT t.prefix, m.multihash FROM claims c JOIN claim_targets t ON t.claim = c.id
     JOIN multihashes m ON m.id = t.target WHERE c.kind = 'serve' ORDER BY m.multihash";

/// What `ClaimStore::names` asks: each device's names, of a key prefix
/// (`?1`). From the few names, crossed in that order, as otherwise every
/// claim target's looked at for the names among them.
pub(super) fn names_sql() -> String {
    format!(
        "SELECT m.multihash, n.name, n.n, cm.multihash, c.id FROM name_claims n CROSS JOIN claims c ON c.id = n.id
         CROSS JOIN claim_targets t ON t.claim = c.id JOIN multihashes m ON m.id = t.target
         LEFT JOIN multihashes cm ON cm.id = c.claim
         WHERE c.kind = 'name' AND t.prefix = ?1 AND {LIVE}"
    )
}

/// What `ClaimStore::keeps` asks.
pub(super) fn keeps_sql() -> String {
    format!(
        "SELECT DISTINCT t.prefix, m.multihash FROM claims c
         JOIN claim_targets t ON t.claim = c.id
         JOIN multihashes m ON m.id = t.target
         WHERE c.kind = 'keep' AND {LIVE}
         ORDER BY m.multihash, t.prefix"
    )
}

/// What `ClaimStore::is_public` asks, of a multihash (`?1`), from the
/// units whose reach it's in to the claims naming them. `CROSS JOIN`
/// holds the planner to that order: left to itself, it reads every claim.
pub(super) fn is_public_sql() -> String {
    format!(
        "WITH RECURSIVE up (unit) AS (
             SELECT r.unit FROM multihashes m JOIN public_reach r ON r.block = m.id WHERE m.multihash = ?1
             UNION SELECT e.unit FROM public_edges e JOIN up ON e.child = up.unit
         )
         SELECT 1 FROM up CROSS JOIN claim_targets t ON t.target = up.unit
         CROSS JOIN claims c ON c.id = t.claim CROSS JOIN public_claims p ON p.id = c.id
         WHERE c.kind = 'public' AND p.mode IN ('{}', '{}') AND {LIVE_ANY} LIMIT 1",
        crate::claim::Public::ANNOUNCE, crate::claim::Public::SERVE,
    )
}

/// The keys each user has authorized: its roots (itself, if it's a key,
/// and the key its first event speaks through, if it's named by one; see
/// `claim::User`), and devices a root has certified and none revoked.
const AUTHORIZED: &str = "
    WITH everyone (user) AS (SELECT key FROM users UNION SELECT key FROM mesh_users),
    roots (user, key) AS (SELECT user, user FROM everyone UNION SELECT r.user, r.key FROM user_roots r JOIN everyone e ON e.user = r.user)
    SELECT user, key FROM roots
    UNION
        SELECT r.user, t.target FROM claims d JOIN claim_targets t ON t.claim = d.id JOIN claim_keys dk ON dk.claim = d.id
        JOIN claim_targets rt ON rt.target = dk.key JOIN sign_claims rs ON rs.id = rt.claim JOIN roots r ON r.key = rs.by
        WHERE d.kind = 'device' AND NOT EXISTS (
            SELECT 1 FROM claim_targets tt JOIN claims tb ON tb.id = tt.claim JOIN claim_keys tbk ON tbk.claim = tb.id
            JOIN claim_targets rt2 ON rt2.target = tbk.key JOIN sign_claims rs2 ON rs2.id = rt2.claim JOIN roots r2 ON r2.key = rs2.by
            WHERE tt.target = dk.key AND tb.kind = 'tomb' AND r2.user = r.user
        )";

/// The id of the user whose view of anchors is looked at: the one the
/// catalog views (`viewing_owner()`), or else the one it acts for. NULL
/// when it acts for everyone and views no one in particular.
const OWNER: &str = "(SELECT id FROM multihashes WHERE multihash = coalesce(viewing_owner(), acting_user()))";

/// Whether the set `s`, the claims row `c`, on the anchor `t.target`,
/// counts in the view of the user with id `owner`: a set for its signer's
/// own view, signed by them, or one for theirs (`s.owner`), signed by
/// them, a user they've given `/anchor/write` on it, or one whose set they
/// said stands on taking it away; not tombed by them. A visitor, no user
/// of the mesh, signs with its own key, which is itself. With no users,
/// every set counts that no tomb targets.
pub(super) fn in_view(c: &str, s: &str, t: &str, owner: &str) -> String {
    format!(
        "(CASE WHEN NOT EXISTS (SELECT 1 FROM users) THEN NOT EXISTS (
             SELECT 1 FROM claim_keys tk JOIN claim_targets x ON x.target = tk.key JOIN claims k ON k.id = x.claim
             WHERE tk.claim = {c}.id AND k.kind = 'tomb')
         ELSE (EXISTS (
             SELECT 1 FROM claim_keys sk JOIN claim_targets st ON st.target = sk.key JOIN sign_claims sg ON sg.id = st.claim
             WHERE sk.claim = {c}.id AND {s}.owner = {owner} AND (
                 EXISTS (SELECT 1 FROM anchor_access aw WHERE aw.owner = {owner} AND aw.anchor = {t}.target AND aw.user = sg.by AND aw.command = 'write')
                 OR EXISTS (SELECT 1 FROM anchor_stood ao WHERE ao.owner = {owner} AND ao.anchor = {t}.target AND ao.user = sg.by AND ao.claim = sk.key)))
         OR EXISTS (
             SELECT 1 FROM claim_keys sk JOIN claim_targets st ON st.target = sk.key
             JOIN sign_claims sg ON sg.id = st.claim JOIN authorized au ON au.key = sg.by
             WHERE sk.claim = {c}.id AND (
                 ({s}.owner IS NULL AND au.user = {owner})
                 OR ({s}.owner = {owner} AND (
                     au.user = {owner}
                     OR EXISTS (SELECT 1 FROM anchor_access aw WHERE aw.owner = {owner} AND aw.anchor = {t}.target AND aw.user = au.user AND aw.command = 'write')
                     OR EXISTS (SELECT 1 FROM anchor_stood ao WHERE ao.owner = {owner} AND ao.anchor = {t}.target AND ao.user = au.user AND ao.claim = sk.key))))))
             AND NOT EXISTS (
                 SELECT 1 FROM claim_keys tk JOIN claim_targets x ON x.target = tk.key JOIN claims k ON k.id = x.claim
                 JOIN claim_keys kk ON kk.claim = k.id JOIN claim_targets kt ON kt.target = kk.key
                 JOIN sign_claims ks ON ks.id = kt.claim JOIN authorized ka ON ka.key = ks.by AND ka.user = {owner}
                 WHERE tk.claim = {c}.id AND k.kind = 'tomb') END)"
    )
}

/// Whether the set `s`, the claims row `c`, on `t.target`, is shared with
/// the user with id `guest`: it counts in a view of the anchor they may
/// read, or it's for their own view.
pub(super) fn shared_with(c: &str, s: &str, t: &str, guest: &str) -> String {
    format!(
        "({s}.owner = {guest} OR EXISTS (
             SELECT 1 FROM anchor_access ar WHERE ar.anchor = {t}.target AND ar.user = {guest} AND ar.command = 'read'
             AND {counts}))",
        counts = in_view(c, s, t, "ar.owner"),
    )
}

/// Whether the user with id `user` may read `owner`'s view of the anchor
/// `t.target`: it's theirs, or they've been given `/anchor/read` on it.
fn may_read(t: &str, owner: &str, user: &str) -> String {
    format!("({owner} = {user} OR EXISTS (SELECT 1 FROM anchor_access ar WHERE ar.owner = {owner} AND ar.anchor = {t}.target AND ar.user = {user} AND ar.command = 'read'))")
}

/// Whether the set `s`, the claims row `c`, on `t.target`, counts in the
/// view looked at (see `OWNER`), if the acting user may read it: for no
/// one in particular, if it counts for anyone.
fn here(c: &str, s: &str, t: &str) -> String {
    let live = LIVE.replace("c.id", &format!("{c}.id"));
    format!(
        "(CASE WHEN coalesce(viewing_owner(), acting_user()) IS NULL THEN {live}
         ELSE (viewing_owner() IS NULL OR acting_user() IS NULL OR {readable}) AND {counts} END)",
        readable = may_read(t, OWNER, acting!()),
        counts = in_view(c, s, t, OWNER),
    )
}

/// The views below, each `CREATE VIEW` as it's kept, if they're as they are
/// now: they're only made again if not, since that's a write, and makes
/// every connection prepare what it had again.
fn views_current(db: &Db, views: &str) -> Result<bool> {
    for name in ["tags", "anchor_values", "anchor_values_any", "anchor_history_sets", "anchor_history_views", "anchor_history", "anchor_history_any_sets", "anchor_history_any_views", "anchor_history_any"] {
        let start = format!("CREATE VIEW {name} ");
        let wanted = views.find(&start).and_then(|at| views.get(at..)).and_then(|rest| rest.split(';').next());
        let kept: Option<String> = db.conn().query_row("SELECT sql FROM sqlite_schema WHERE type = 'view' AND name = ?1", [name], |row| row.get(0)).optional()?;
        if wanted.is_none() || kept.as_deref() != wanted {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Who signed what, and who may: see the module's documentation.
const AUTH_TABLES: &str = "
         -- The multihash every claim is known by: its own, or for a
         -- dissolved one its identity, which is what claims about it
         -- target.
         CREATE TABLE IF NOT EXISTS claim_keys (
             claim INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             key INTEGER NOT NULL REFERENCES multihashes (id)
         );
         CREATE INDEX IF NOT EXISTS claim_keys_key ON claim_keys (key);
         -- Who signed claims, when they say, the sign they made before,
         -- by multihash, and the signature, checked before it's put.
         CREATE TABLE IF NOT EXISTS sign_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             by INTEGER NOT NULL REFERENCES multihashes (id),
             at INTEGER NOT NULL,
             sig BLOB NOT NULL,
             prev INTEGER REFERENCES multihashes (id)
         );
         CREATE INDEX IF NOT EXISTS sign_claims_by ON sign_claims (by);
         -- What's left of signs collected, by multihash: their place in
         -- their key's chain, which revoking it follows back from the last
         -- sign trusted. `id` was its claim's row, for the order they came.
         CREATE TABLE IF NOT EXISTS sign_stubs (
             sign INTEGER PRIMARY KEY REFERENCES multihashes (id),
             id INTEGER NOT NULL,
             by INTEGER NOT NULL REFERENCES multihashes (id),
             at INTEGER NOT NULL,
             prev INTEGER REFERENCES multihashes (id)
         );
         CREATE INDEX IF NOT EXISTS sign_stubs_by ON sign_stubs (by, id);
         CREATE INDEX IF NOT EXISTS sign_stubs_prev ON sign_stubs (prev);
         -- The host's users who keep things here, by uid: the key this
         -- repo signs with for each, and the user's root key, once it has
         -- one. Until then an account's device key is its user.
         CREATE TABLE IF NOT EXISTS accounts (
             uid INTEGER PRIMARY KEY,
             device INTEGER REFERENCES multihashes (id),
             user INTEGER REFERENCES multihashes (id)
         );
         -- Every user claims count for: once there are any, a claim
         -- counts only for a user one of whose keys signs it.
         CREATE VIEW IF NOT EXISTS users (key) AS
             SELECT DISTINCT coalesce(user, device) FROM accounts WHERE coalesce(user, device) IS NOT NULL;
         -- The root events that count, each with the user it's of: a first
         -- event, signed by the key it names, whose multihash is the user's
         -- name's (see `claim::User`); and each rotation after an event that
         -- counts, signed by the key that event committed to, unless another
         -- rotation after it is signed by that key too (see `claim::Rotate`).
         CREATE VIEW IF NOT EXISTS root_chain (user, event, prior, key) AS
             WITH RECURSIVE chain (user, event, prior, key, next) AS (
                 SELECT c.claim, c.claim, NULL, e.key, e.next FROM root_events e JOIN claims c ON c.id = e.id
                 WHERE e.prior IS NULL AND EXISTS (
                     SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim WHERE st.target = c.claim AND sg.by = e.key)
                 UNION
                 SELECT ch.user, c.claim, ch.event, e.key, e.next FROM chain ch
                 JOIN root_events e ON e.prior = ch.event AND e.hidden = ch.next JOIN claims c ON c.id = e.id
                 WHERE EXISTS (
                     SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim WHERE st.target = c.claim AND sg.by = e.key)
                 AND NOT EXISTS (
                     SELECT 1 FROM root_events e2 JOIN claims c2 ON c2.id = e2.id
                     WHERE e2.prior = ch.event AND e2.hidden = ch.next AND e2.id != e.id AND EXISTS (
                         SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim WHERE st.target = c2.claim AND sg.by = e2.key))
             )
             SELECT user, event, prior, key FROM chain;
         -- Every root key each user named by a first event has had: each
         -- names them, wherever a key's named.
         CREATE VIEW IF NOT EXISTS user_keys (user, key) AS
             SELECT DISTINCT user, key FROM root_chain;
         -- The root key each such user signs with now: the latest, which no
         -- rotation that counts follows.
         CREATE VIEW IF NOT EXISTS user_roots (user, key) AS
             SELECT r.user, r.key FROM root_chain r WHERE NOT EXISTS (SELECT 1 FROM root_chain s WHERE s.prior = r.event);
         -- The keys each user has authorized, kept up to date as
         -- certificates and revocations arrive.
         CREATE TABLE IF NOT EXISTS authorized (
             user INTEGER NOT NULL,
             key INTEGER NOT NULL,
             PRIMARY KEY (user, key)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS authorized_key ON authorized (key);
         -- Who may read or write users' views of anchors, as the main
         -- mesh's grants say: worked out from them, and kept here for
         -- counting sets, by `owner`'s view, `user` given `command`.
         CREATE TABLE IF NOT EXISTS anchor_access (
             owner INTEGER NOT NULL,
             anchor INTEGER NOT NULL,
             user INTEGER NOT NULL,
             command TEXT NOT NULL CHECK (command IN ('read', 'write')),
             PRIMARY KEY (owner, anchor, user, command)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS anchor_access_user ON anchor_access (user, anchor);
         -- The main mesh's users, as its grants say, whether or not they've
         -- an account here: whose devices are worked out too, so what they
         -- sign for others' views, and others' views they're let read, can
         -- be told to be theirs.
         CREATE TABLE IF NOT EXISTS mesh_users (
             key INTEGER PRIMARY KEY
         );
         -- Sets, by multihash, that count in `owner`'s view of an anchor
         -- though `user`, who made them, may no longer write it: what a
         -- grant taking write away said stands, and before it.
         CREATE TABLE IF NOT EXISTS anchor_stood (
             owner INTEGER NOT NULL,
             anchor INTEGER NOT NULL,
             user INTEGER NOT NULL,
             claim INTEGER NOT NULL,
             PRIMARY KEY (owner, anchor, user, claim)
         ) WITHOUT ROWID;
         -- Users' views of anchors linked to here (see `claim::view`):
         -- what each is a view of, and whose, as SQL can't work it out.
         CREATE TABLE IF NOT EXISTS anchor_views (
             view INTEGER PRIMARY KEY,
             anchor INTEGER NOT NULL,
             owner INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS anchor_views_anchor ON anchor_views (anchor);";

/// The views, made afresh each time, since what counts changes.
fn views() -> String {
    // Sets for the acting user's view by others: their own are `LIVE`
    let mine = ["(s.owner = ", acting!(), " AND ", &in_view("c", "s", "t", acting!()), ")"].concat();
    format!(
        "DROP VIEW IF EXISTS tags;
         DROP VIEW IF EXISTS anchor_values;
         DROP VIEW IF EXISTS anchor_values_any;
         DROP VIEW IF EXISTS anchor_history;
         DROP VIEW IF EXISTS anchor_history_any;
         DROP VIEW IF EXISTS anchor_history_sets;
         DROP VIEW IF EXISTS anchor_history_views;
         DROP VIEW IF EXISTS anchor_history_any_sets;
         DROP VIEW IF EXISTS anchor_history_any_views;
         -- Every block's tags that count for the acting user. A simple
         -- tag's name is its identity digest, after the multihash's code
         -- and length varint (one byte, or two from 128).
         CREATE VIEW tags (target, tag, name) AS
             SELECT DISTINCT t.target, g.into_,
                 CASE WHEN g.into_prefix = x'0155' AND substr(i.multihash, 1, 1) = x'00' THEN
                     CAST(substr(i.multihash, CASE WHEN length(i.multihash) <= 129 THEN 3 ELSE 4 END) AS TEXT)
                 END
             FROM claim_targets t
             JOIN claims c ON c.id = t.claim
             JOIN group_claims g ON g.id = c.id
             JOIN multihashes i ON i.id = g.into_
             WHERE {LIVE};
         {values}
         {any}
         -- Everything an anchor's been: what's referenced, as it's the
         -- anchor's history, till the sets saying so are tombed. For the
         -- acting user, what counts in any view of it they may read, and
         -- in each view of it linked to here, as that view. Each half is a
         -- view of its own, as SQLite can't look a value up in a union
         -- joined to something else, a walk up through history, without
         -- working all of it out first: such a walk joins each half.
         CREATE VIEW anchor_history_sets (anchor, value) AS
             SELECT t.target, s.value FROM set_claims s
             JOIN claims c ON c.id = s.id JOIN claim_targets t ON t.claim = c.id
             WHERE {LIVE} OR (acting_user() IS NOT NULL AND ({mine} OR EXISTS (
                 SELECT 1 FROM anchor_access ar WHERE ar.anchor = t.target AND ar.user = {acting} AND ar.command = 'read' AND {read})));
         CREATE VIEW anchor_history_views (anchor, value) AS
             SELECT v.view, s.value FROM anchor_views v
             JOIN claim_targets t ON t.target = v.anchor JOIN claims c ON c.id = t.claim JOIN set_claims s ON s.id = c.id
             WHERE (acting_user() IS NULL OR {readable}) AND {viewed};
         CREATE VIEW anchor_history (anchor, value) AS
             SELECT anchor, value FROM anchor_history_sets UNION ALL SELECT anchor, value FROM anchor_history_views;
         CREATE VIEW anchor_history_any_sets (anchor, value) AS
             SELECT t.target, s.value FROM set_claims s
             JOIN claims c ON c.id = s.id JOIN claim_targets t ON t.claim = c.id
             WHERE {LIVE_ANY};
         CREATE VIEW anchor_history_any_views (anchor, value) AS
             SELECT v.view, s.value FROM anchor_views v
             JOIN claim_targets t ON t.target = v.anchor JOIN claims c ON c.id = t.claim JOIN set_claims s ON s.id = c.id
             WHERE {viewed};
         CREATE VIEW anchor_history_any (anchor, value) AS
             SELECT anchor, value FROM anchor_history_any_sets UNION ALL SELECT anchor, value FROM anchor_history_any_views;",
        acting = acting!(),
        mine = mine,
        read = in_view("c", "s", "t", "ar.owner"),
        readable = may_read("t", "v.owner", acting!()),
        viewed = in_view("c", "s", "t", "v.owner"),
        values = anchor_values("anchor_values", &here("c", "s", "t"), &here("c2", "s2", "t2")),
        any = anchor_values("anchor_values_any", LIVE_ANY, &LIVE_ANY.replace("c.id", "c2.id")),
    )
}

/// A view of what each anchor is now: its heads, the sets that count which
/// no other that counts replaces, by naming it in its `prev` or, for an
/// older build's set, saying none, by coming after it, by `at` and then the
/// value's multihash. More than one row for an anchor is a fork.
fn anchor_values(name: &str, live: &str, live2: &str) -> String {
    format!(
        "CREATE VIEW {name} (anchor, value, prefix, claim, at) AS
             SELECT t.target, s.value, s.value_prefix, c.id, s.at FROM set_claims s
             JOIN claims c ON c.id = s.id
             JOIN claim_targets t ON t.claim = c.id
             JOIN multihashes v ON v.id = s.value
             WHERE {live} AND NOT EXISTS (
                 SELECT 1 FROM set_prev p
                 JOIN claims c2 ON c2.id = p.claim
                 JOIN set_claims s2 ON s2.id = c2.id
                 JOIN claim_targets t2 ON t2.claim = c2.id
                 WHERE p.prev = (SELECT key FROM claim_keys WHERE claim = c.id) AND t2.target = t.target AND {live2}
             ) AND NOT EXISTS (
                 SELECT 1 FROM set_claims s2
                 JOIN claims c2 ON c2.id = s2.id
                 JOIN claim_targets t2 ON t2.claim = c2.id
                 JOIN multihashes v2 ON v2.id = s2.value
                 WHERE t2.target = t.target AND s2.after = 0 AND {live2}
                     AND (s2.at > s.at OR (s2.at = s.at AND v2.multihash > v.multihash))
             );"
    )
}

/// The tables, made if they're not there.
const SCHEMA: &str =
        "-- Every claim, of any type. `claim` is a precipitated claim's
         -- multihash, NULL for a dissolved one, which has none; `kind` is
         -- its type, as the claim's own `claim` key says it.
         CREATE TABLE IF NOT EXISTS claims (
             id INTEGER PRIMARY KEY,
             claim INTEGER UNIQUE REFERENCES multihashes (id),
             kind TEXT NOT NULL CHECK (kind IN ('group', 'keep', 'set', 'tomb', 'sign', 'device', 'lost', 'grant', 'serve', 'same', 'public', 'name', 'next', 'user', 'rotate', 'attr', 'derive'))
         );
         -- The keeps, few among many claims, found without reading every
         -- claim. Partial, so it's never taken for a walk of another kind,
         -- as an index of every kind was for the lost, by the hundred
         -- thousand.
         CREATE INDEX IF NOT EXISTS claims_keep ON claims (id) WHERE kind = 'keep';
         -- As few, and asked for with every member's connection
         CREATE INDEX IF NOT EXISTS claims_grant ON claims (id) WHERE kind = 'grant';
         CREATE INDEX IF NOT EXISTS claims_device ON claims (id) WHERE kind = 'device';
         -- As few, and asked for at every look at the standing jobs
         CREATE INDEX IF NOT EXISTS claims_serve ON claims (id) WHERE kind = 'serve';
         -- Every claim's targets, which every type has.
         CREATE TABLE IF NOT EXISTS claim_targets (
             claim INTEGER NOT NULL REFERENCES claims (id) ON DELETE CASCADE,
             target INTEGER NOT NULL REFERENCES multihashes (id),
             prefix BLOB NOT NULL,
             PRIMARY KEY (claim, target, prefix)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS claim_targets_target ON claim_targets (target);
         -- What the dissolved claims a tomb retracts were about, as its
         -- targets say: once they've gone, no row of theirs does.
         CREATE TABLE IF NOT EXISTS tombs_about (
             claim INTEGER NOT NULL REFERENCES claims (id) ON DELETE CASCADE,
             target INTEGER NOT NULL REFERENCES multihashes (id),
             PRIMARY KEY (claim, target)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS tombs_about_target ON tombs_about (target);
         -- What a set says its anchors are, and as of when.
         CREATE TABLE IF NOT EXISTS set_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             value INTEGER NOT NULL REFERENCES multihashes (id),
             value_prefix BLOB NOT NULL,
             at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS set_claims_value ON set_claims (value);
         -- When a lost claim says its targets couldn't be found.
         CREATE TABLE IF NOT EXISTS lost_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             at INTEGER NOT NULL
         );
         -- The sets a set replaces, by their multihashes, as its `prev`
         -- says; a set saying none has none here, and `after` set.
         CREATE TABLE IF NOT EXISTS set_prev (
             claim INTEGER NOT NULL REFERENCES claims (id) ON DELETE CASCADE,
             prev INTEGER NOT NULL REFERENCES multihashes (id),
             prefix BLOB NOT NULL,
             PRIMARY KEY (claim, prev, prefix)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS set_prev_prev ON set_prev (prev);
         -- The paths a set says it wrote, though they hold what they did.
         CREATE TABLE IF NOT EXISTS set_wrote (
             claim INTEGER NOT NULL REFERENCES claims (id) ON DELETE CASCADE,
             path BLOB NOT NULL,
             PRIMARY KEY (claim, path)
         ) WITHOUT ROWID;
         -- Which time a keep keeps its targets, if not the first.
         CREATE TABLE IF NOT EXISTS keep_n (
             claim INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             n INTEGER NOT NULL
         );
         -- How many failures it takes to lose what a keep keeps, if it
         -- says, rather than leaving it to the mesh.
         CREATE TABLE IF NOT EXISTS keep_copies (
             claim INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             copies INTEGER NOT NULL
         );
         -- The devices a keep's pinned on, by key: each holds a copy of
         -- what it keeps, within its capacity.
         CREATE TABLE IF NOT EXISTS keep_on (
             claim INTEGER NOT NULL REFERENCES claims (id) ON DELETE CASCADE,
             device INTEGER NOT NULL REFERENCES multihashes (id),
             prefix BLOB NOT NULL,
             PRIMARY KEY (claim, device)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS keep_on_device ON keep_on (device);
         -- This machine's pins it won't hold, as its capacity hasn't room
         -- for them beside those that came before.
         CREATE TABLE IF NOT EXISTS pin_refused (
             claim INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE
         );
         -- A grant, as its canonical bytes: they're read only to work out
         -- who holds what in a mesh, all at once.
         -- A user's root events, whole: their first, a user claim, and
         -- rotations of their root key.
         CREATE TABLE IF NOT EXISTS user_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             data BLOB NOT NULL
         );
         -- The same, by multihash, as SQL can't work it out: the event a
         -- rotation follows, none for a first; the key it makes root, that
         -- key's hidden name, and the hidden name it commits to succeed it.
         CREATE TABLE IF NOT EXISTS root_events (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             prior INTEGER REFERENCES multihashes (id),
             key INTEGER NOT NULL REFERENCES multihashes (id),
             hidden INTEGER NOT NULL REFERENCES multihashes (id),
             next INTEGER NOT NULL REFERENCES multihashes (id)
         );
         CREATE INDEX IF NOT EXISTS root_events_prior ON root_events (prior);
         CREATE TABLE IF NOT EXISTS grant_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             data BLOB NOT NULL
         );
         -- Serve claims, whole, with when and whose view each is for,
         -- which is how they count, as sets do.
         CREATE TABLE IF NOT EXISTS serve_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             data BLOB NOT NULL,
             at INTEGER NOT NULL,
             owner INTEGER REFERENCES multihashes (id)
         );
         -- The lens a same claim reads its targets through, NULL for each
         -- codec's data model.
         CREATE TABLE IF NOT EXISTS same_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             lens TEXT
         );
         -- The mode a public claim makes its targets public in, and which
         -- time it does.
         CREATE TABLE IF NOT EXISTS public_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             mode TEXT NOT NULL,
             n INTEGER NOT NULL DEFAULT 0
         );
         -- What a name claim calls a device, and which time it does.
         CREATE TABLE IF NOT EXISTS name_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             name TEXT NOT NULL,
             n INTEGER NOT NULL DEFAULT 0
         );
         -- An attribute's name, and what it says as text, to look for, if
         -- it's anything; the claim itself holds the rest.
         CREATE TABLE IF NOT EXISTS attr_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             name TEXT NOT NULL,
             text TEXT,
             data BLOB NOT NULL
         );
         -- What's made from what: the claim, and each thing it says its
         -- targets are from, to find it by. It only says so, so these
         -- aren't among what refers to a block, which would keep it.
         CREATE TABLE IF NOT EXISTS derive_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             data BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS derive_from (
             source INTEGER NOT NULL REFERENCES multihashes (id),
             claim INTEGER NOT NULL REFERENCES derive_claims (id) ON DELETE CASCADE,
             PRIMARY KEY (source, claim)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS derive_from_claim ON derive_from (claim);
         -- Which time a group claim's made, where it isn't the first.
         CREATE TABLE IF NOT EXISTS group_n (
             claim INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             n INTEGER NOT NULL
         );
         -- What's public, kept by unit: what a public claim names, and
         -- each anchor or group what it names reaches. A unit's reach is
         -- what it links to, however deep, here or not, short of other
         -- units, which are its edges: for an anchor, from what it is now;
         -- for a group, from its members. Kept up as blocks arrive and
         -- units change, each unit apart, so an anchor changing walks only
         -- its own tree; whether a block's public is a lookup and a walk up
         -- the few units, whoever asks. Whether it counts is the claims'
         -- to say, so a tomb of one needs nothing taken away.
         DROP TABLE IF EXISTS public_blocks;
         CREATE TABLE IF NOT EXISTS public_units (
             unit INTEGER PRIMARY KEY REFERENCES multihashes (id)
         );
         CREATE TABLE IF NOT EXISTS public_reach (
             block INTEGER NOT NULL REFERENCES multihashes (id),
             unit INTEGER NOT NULL REFERENCES public_units (unit) ON DELETE CASCADE,
             PRIMARY KEY (block, unit)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS public_reach_unit ON public_reach (unit);
         CREATE TABLE IF NOT EXISTS public_edges (
             unit INTEGER NOT NULL REFERENCES public_units (unit) ON DELETE CASCADE,
             child INTEGER NOT NULL REFERENCES multihashes (id),
             PRIMARY KEY (unit, child)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS public_edges_child ON public_edges (child);
         -- What each holder holds (see `kept`): a keep's target, or an
         -- anchor with a set that counts for someone, reaches what it links
         -- to, however deep, here or not, short of other holders, its
         -- edges; an anchor from everything it's been. Whether a holder
         -- counts, and for whom, is the claims' to say when asked.
         CREATE TABLE IF NOT EXISTS kept_reach (
             block INTEGER NOT NULL REFERENCES multihashes (id),
             holder INTEGER NOT NULL REFERENCES multihashes (id),
             PRIMARY KEY (block, holder)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS kept_reach_holder ON kept_reach (holder);
         CREATE TABLE IF NOT EXISTS kept_edges (
             holder INTEGER NOT NULL REFERENCES multihashes (id),
             child INTEGER NOT NULL REFERENCES multihashes (id),
             PRIMARY KEY (holder, child)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS kept_edges_child ON kept_edges (child);
         -- What's particular to each type; a tomb has nothing but targets.
         CREATE TABLE IF NOT EXISTS group_claims (
             id INTEGER PRIMARY KEY REFERENCES claims (id) ON DELETE CASCADE,
             into_ INTEGER NOT NULL REFERENCES multihashes (id),
             into_prefix BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS group_claims_into ON group_claims (into_);";

/// One of a key's signs, as a chain has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub sign: Link,
    /// The sign before it, unless it's the key's first.
    pub prev: Option<Link>,
    /// When it says it was.
    pub at: u64,
    /// How many claims it signs: none, once it's collected.
    pub claims: usize,
}

/// A keep pinning something, as `ClaimStore::pins` finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub targets: Vec<Link>,
    /// The devices it's pinned on, by key.
    pub on: Vec<Link>,
    /// Whether this machine refuses it, for want of room.
    pub refused: bool,
}

/// Admits canonical claims, keeping them as rows.
pub struct ClaimStore {
    db: Db,
    /// The multihash of the user the catalog acts as, which SQL reads as
    /// `acting_user()`: None for everyone.
    acting: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    /// The multihash of the user whose views of anchors are looked at,
    /// which SQL reads as `viewing_owner()`: None for the acting user's.
    viewing: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    /// Whether this is a catalog's own database, with the links what's kept
    /// is walked by (see `kept`): once found, it stays so.
    catalog: std::cell::Cell<bool>,
}

/// One of the host's users, as this repo knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub uid: u32,
    /// The key the repo signs with for it, if it's said anything yet.
    pub device: Option<Link>,
    /// Its user, once it's in a mesh: a root key, or a name a first event
    /// gives (see `claim::User`).
    pub user: Option<Link>,
}

impl Account {
    /// Who claims count for when it acts: its user, or until it has one,
    /// its device.
    pub fn acts_for(&self) -> Option<&Link> {
        self.user.as_ref().or(self.device.as_ref())
    }
}

/// A sign's CID, from its multihash: it's never dissolved.
fn sign_cid(multihash: &[u8]) -> Result<Link> {
    link(&[0x01, 0x71], multihash)
}

/// A link back out of its prefix and multihash.
fn link(prefix: &[u8], multihash: &[u8]) -> Result<Link> {
    Link::decode(&[prefix, multihash].concat())
        .map_err(|e| Error::Invalid { store: NAME, reason: format!("CID: {e:?}") })
}

/// A link's prefix and multihash, for rows.
fn split(link: &Link) -> Result<(Vec<u8>, Multihash)> {
    let bytes = link.to_bytes();
    let (prefix, multihash) = split_cid(&bytes).ok_or_else(|| Error::Invalid { store: NAME, reason: format!("CID {link}") })?;
    Ok((prefix.to_vec(), super::decode_key(NAME, &multihash.to_bytes())?))
}

/// Every grant here: see `ClaimStore::grants`.
pub(super) const GRANTS: &str = "SELECT c.id, m.multihash FROM claims c JOIN multihashes m ON m.id = c.claim WHERE c.kind = 'grant' ORDER BY c.id";

/// Who a key can sign for: see `ClaimStore::users_of`.
pub(super) const USERS_OF: &str = "WITH certified (who, by) AS (
         SELECT rs.by, rs.by FROM multihashes m JOIN claim_targets t ON t.target = m.id
         JOIN claims d ON d.id = t.claim JOIN claim_keys dk ON dk.claim = d.id
         JOIN claim_targets rt ON rt.target = dk.key JOIN sign_claims rs ON rs.id = rt.claim
         WHERE m.multihash = ?1 AND d.kind = 'device' AND NOT EXISTS (
             SELECT 1 FROM claim_targets tt JOIN claims tb ON tb.id = tt.claim JOIN claim_keys tbk ON tbk.claim = tb.id
             JOIN claim_targets rt2 ON rt2.target = tbk.key JOIN sign_claims rs2 ON rs2.id = rt2.claim
             WHERE tt.target = dk.key AND tb.kind = 'tomb'
                 AND (rs2.by = rs.by OR rs2.by IN (SELECT key FROM user_roots WHERE user IN (SELECT user FROM user_roots WHERE key = rs.by))))
     )
     SELECT DISTINCT u.multihash FROM (
         SELECT who FROM certified
         UNION SELECT r.user FROM certified c JOIN user_roots r ON r.key = c.by
         UNION SELECT r.user FROM user_roots r JOIN multihashes k ON k.id = r.key WHERE k.multihash = ?1
     ) w CROSS JOIN multihashes u ON u.id = w.who ORDER BY u.multihash";

/// What a user's certified: see `ClaimStore::certified_by`.
pub(super) const CERTIFIED_BY: &str = "SELECT DISTINCT t.prefix, m.multihash FROM claims d
     JOIN claim_targets t ON t.claim = d.id JOIN multihashes m ON m.id = t.target JOIN claim_keys dk ON dk.claim = d.id
     WHERE d.kind = 'device' AND EXISTS (
         SELECT 1 FROM claim_targets rt JOIN sign_claims rs ON rs.id = rt.claim JOIN multihashes b ON b.id = rs.by
         WHERE rt.target = dk.key AND (b.multihash = ?1 OR rs.by IN (
             SELECT r.key FROM user_keys r JOIN multihashes u ON u.id = r.user WHERE u.multihash = ?1))
     ) ORDER BY m.multihash";

/// A claim's CID, by its multihash: a CIDv1 of dag-cbor, as every claim
/// is, its multihash an identity one if it's dissolved.
pub(super) fn claim_link(multihash: &[u8]) -> Result<Link> {
    link(&[0x01, 0x71], multihash)
}

/// Rows of (prefix, multihash) as links.
pub(super) fn links(rows: impl Iterator<Item = rusqlite::Result<(Vec<u8>, Vec<u8>)>>) -> Result<Vec<Link>> {
    rows.map(|row| {
        let (prefix, multihash) = row?;
        link(&prefix, &multihash)
    })
    .collect()
}

pub(super) fn pair(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Vec<u8>, Vec<u8>)> {
    Ok((row.get(0)?, row.get(1)?))
}

impl ClaimStore {
    pub fn open(db: Db) -> Result<Self> {
        let acting = std::sync::Arc::new(std::sync::Mutex::new(None));
        let state = std::sync::Arc::clone(&acting);
        db.conn().create_scalar_function("acting_user", 0, rusqlite::functions::FunctionFlags::SQLITE_UTF8, move |_| {
            Ok(state.lock().ok().and_then(|acting| acting.clone()))
        })?;
        let viewing = std::sync::Arc::new(std::sync::Mutex::new(None));
        let state = std::sync::Arc::clone(&viewing);
        db.conn().create_scalar_function("viewing_owner", 0, rusqlite::functions::FunctionFlags::SQLITE_UTF8, move |_| {
            Ok(state.lock().ok().and_then(|viewing| viewing.clone()))
        })?;
        db.conn().execute_batch(SCHEMA)?;
        // From when a keep could stop short of what its targets link to, at
        // a frontier, which this build no longer reads
        if db.conn().prepare("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'keep_beyond'")?.exists([])? {
            let bounded: i64 = db.conn().query_row("SELECT count(DISTINCT claim) FROM keep_beyond", [], |row| row.get(0))?;
            if bounded > 0 {
                return Err(Error::Invalid { store: NAME, reason: format!("keeps that stop at a frontier ({bounded}), which this build no longer reads: `hk keep rm` them with the build that made them, then keep them again whole") });
            }
            db.conn().execute_batch("DROP TABLE keep_beyond")?;
        }
        // From when a repo had one user, in a table, and authorized keys
        // weren't anyone's in particular
        let single: Option<Id> = if db.conn().prepare("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'users'")?.exists([])? {
            let user = db.conn().query_row("SELECT key FROM users", [], |row| row.get(0)).optional()?;
            db.conn().execute_batch("DROP TABLE users")?;
            user
        } else {
            None
        };
        if !db.conn().prepare("SELECT 1 FROM pragma_table_info('authorized') WHERE name = 'user'")?.exists([])? {
            db.conn().execute_batch("DROP TABLE IF EXISTS authorized")?;
        }
        // From before rotations: a user's root was their first event's key
        if !db.conn().prepare("SELECT 1 FROM sqlite_schema WHERE type = 'view' AND name = 'root_chain'")?.exists([])? {
            db.conn().execute_batch("DROP VIEW IF EXISTS user_roots")?;
        }
        db.conn().execute_batch(AUTH_TABLES)?;
        if let Some(user) = single {
            db.conn().execute(
                "INSERT INTO accounts (uid, user) VALUES (?1, ?2) ON CONFLICT (uid) DO UPDATE SET user = excluded.user",
                params![rustix::process::getuid().as_raw(), user],
            )?;
        }
        if !db.conn().prepare("SELECT 1 FROM pragma_table_info('set_claims') WHERE name = 'after'")?.exists([])? {
            // Whether a set says which it replaces, as `prev`, or is an
            // older build's, replacing every set before it
            db.conn().execute_batch("ALTER TABLE set_claims ADD COLUMN after INTEGER NOT NULL DEFAULT 0")?;
        }
        if !db.conn().prepare("SELECT 1 FROM pragma_table_info('set_claims') WHERE name = 'owner'")?.exists([])? {
            // Whose view of its anchors a set's for, if not its signer's
            db.conn().execute_batch("ALTER TABLE set_claims ADD COLUMN owner INTEGER REFERENCES multihashes (id)")?;
        }
        let views = views();
        if !views_current(&db, &views)? {
            db.conn().execute_batch(&views)?;
        }
        let chained = db.conn().prepare("SELECT 1 FROM pragma_table_info('sign_claims') WHERE name = 'prev'")?.exists([])?;
        if !chained {
            db.conn().execute_batch("ALTER TABLE sign_claims ADD COLUMN prev INTEGER REFERENCES multihashes (id)")?;
        }
        db.conn().execute_batch("CREATE INDEX IF NOT EXISTS sign_claims_prev ON sign_claims (prev)")?;
        widen_kinds(&db)?;
        let store = Self { db, acting, viewing, catalog: std::cell::Cell::new(false) };
        store.key_claims()?;
        store.tomb_rows()?;
        store.event_rows()?;
        // Stale, as another build or a crash can leave it: whatever was
        // walked while it was so is walked again with it
        if !store.authorized_current()? {
            store.db.atomically(|| {
                store.authorize()?;
                store.rebuild_kept()
            })?;
        }
        Ok(store)
    }

    /// Give every claim its row in `claim_keys`, for claims put before
    /// there was the table.
    fn key_claims(&self) -> Result<()> {
        let rows: Vec<(Id, Option<Id>, String)> = self.db.conn()
            .prepare_cached("SELECT id, claim, kind FROM claims WHERE id NOT IN (SELECT claim FROM claim_keys)")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, claim, kind) in rows {
            let key = match (claim, self.claim(id, &kind)) {
                (Some(key), _) => key,
                (None, Ok(claim)) => self.db.intern(claim.cid().multihash())?,
                // Rows which aren't a whole claim have nothing to be about
                (None, Err(_)) => continue,
            };
            self.db.conn().prepare_cached("INSERT INTO claim_keys (claim, key) VALUES (?1, ?2)")?.execute([id, key])?;
        }
        Ok(())
    }

    /// Give every tomb its rows in `tombs_about`, for tombs put before
    /// there was the table, or by an older build still running: those after
    /// the last that has them.
    fn tomb_rows(&self) -> Result<()> {
        let after = |sql: &str| -> Result<Vec<Id>> {
            Ok(self.db.conn()
                .prepare_cached(sql)?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        // Most tombs that have none retract no dissolved claim
        let missing = "SELECT c.id FROM claims c WHERE c.kind = 'tomb' AND c.id > (SELECT coalesce(max(claim), 0) FROM tombs_about)
             AND EXISTS (SELECT 1 FROM claim_targets t JOIN multihashes m ON m.id = t.target WHERE t.claim = c.id AND substr(m.multihash, 1, 1) = x'00')";
        if after(missing)?.is_empty() {
            return Ok(());
        }
        self.db.atomically(|| {
            for id in after(missing)? {
                if let Claim::Tomb(tomb) = self.claim(id, "tomb")? {
                    self.tomb_about(id, &tomb)?;
                }
            }
            Ok(())
        })
    }

    /// Note what the dissolved claims a tomb retracts were about.
    fn tomb_about(&self, id: Id, tomb: &crate::claim::Tomb) -> Result<()> {
        let mut stmt = self.db.conn().prepare_cached("INSERT OR IGNORE INTO tombs_about (claim, target) VALUES (?1, ?2)")?;
        for claim in tomb.target().iter().filter_map(crate::claim::dissolved) {
            for target in claim.target() {
                stmt.execute([id, self.db.intern(target.multihash())?])?;
            }
        }
        Ok(())
    }

    /// The tombs of dissolved claims that were about this, by the
    /// multihashes they're known by, given its own's bytes.
    pub fn tombs_once_about(&self, multihash: &[u8]) -> Result<Vec<Multihash>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT km.multihash FROM multihashes m JOIN tombs_about t ON t.target = m.id JOIN claim_keys k ON k.claim = t.claim
                 JOIN multihashes km ON km.id = k.key WHERE m.multihash = ?1",
            )?
            .query_map([multihash], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|bytes| decode_key(NAME, bytes)).collect()
    }

    /// The key that signed a claim, if it's a sign.
    pub fn signer(&self, key: Key<'_>) -> Result<Option<Multihash>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(None);
        };
        let by: Option<Vec<u8>> = self.db.conn()
            .prepare_cached("SELECT m.multihash FROM claims c JOIN sign_claims s ON s.id = c.id JOIN multihashes m ON m.id = s.by WHERE c.claim = ?1")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        by.map(|bytes| decode_key(NAME, &bytes)).transpose()
    }

    /// Give every root event its row in `root_events`, for first events put
    /// before there was the table.
    fn event_rows(&self) -> Result<()> {
        let rows: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached("SELECT id, data FROM user_claims WHERE id NOT IN (SELECT id FROM root_events)")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, data) in rows {
            if let Some(claim) = Claim::parse(&data) {
                self.root_event(id, &claim)?;
            }
        }
        Ok(())
    }

    /// A root event's row in `root_events`, if it's one (see `root_chain`).
    fn root_event(&self, id: Id, claim: &Claim) -> Result<()> {
        let (prior, key, next) = match claim {
            Claim::User(user) => (None, user.root(), user.next()),
            Claim::Rotate(rotate) => (rotate.prior(), Some(rotate.key()), rotate.next()),
            _ => return Ok(()),
        };
        let (Some(key), Some(hidden)) = (key, key.and_then(crate::keys::hidden)) else {
            return Ok(());
        };
        let prior = prior.map(|prior| self.db.intern(prior.multihash())).transpose()?;
        self.db.conn()
            .prepare_cached("INSERT OR IGNORE INTO root_events (id, prior, key, hidden, next) VALUES (?1, ?2, ?3, ?4, ?5)")?
            .execute(params![id, prior, self.db.intern(key.multihash())?, self.db.intern(hidden.multihash())?, self.db.intern(next.multihash())?])?;
        Ok(())
    }

    /// Whether a claim coming might change the keys users have authorized:
    /// see `AUTHORIZED`. That's a certificate, which may be signed already; a
    /// tomb of one; or a user's signature, of either. A device's signature,
    /// which most are, says nothing about who's authorized.
    fn changes_who_is_authorized(&self, claim: &Claim) -> Result<bool> {
        Ok(match claim {
            Claim::Device(_) | Claim::User(_) | Claim::Rotate(_) => true,
            // A root's, which may sign a root event too
            Claim::Sign(sign) => self.db.conn()
                .prepare_cached(
                    "SELECT 1 FROM multihashes m WHERE m.multihash = ?1
                     AND (m.id IN (SELECT key FROM users) OR m.id IN (SELECT key FROM mesh_users) OR m.id IN (SELECT key FROM root_events))",
                )?
                .exists([sign.by().multihash().to_bytes()])?,
            Claim::Tomb(tomb) => {
                let mut certificate = self.db.conn().prepare_cached(
                    "SELECT 1 FROM multihashes m JOIN claim_keys k ON k.key = m.id JOIN claims c ON c.id = k.claim
                     WHERE m.multihash = ?1 AND c.kind = 'device'",
                )?;
                let mut any = false;
                for target in tomb.target() {
                    any = any || certificate.exists([target.multihash().to_bytes()])?;
                }
                any
            },
            _ => false,
        })
    }

    /// Recompute the keys the user has authorized.
    fn authorize(&self) -> Result<()> {
        self.db.conn().execute_batch(&format!("DELETE FROM authorized; INSERT OR IGNORE INTO authorized (user, key) {AUTHORIZED};"))?;
        Ok(())
    }

    /// Work out who's authorized again, saying whether that changed: a
    /// user's sign mostly signs no certificate, and what's kept is walked
    /// afresh only when it does.
    fn reauthorize(&self) -> Result<bool> {
        let authorized = || -> Result<Vec<(Id, Id)>> {
            Ok(self.db.conn().prepare_cached("SELECT user, key FROM authorized ORDER BY user, key")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
        };
        let before = authorized()?;
        self.authorize()?;
        Ok(authorized()? != before)
    }

    /// Whether the keys kept as authorized are those that are.
    #[cfg(test)]
    pub(crate) fn is_authorized_current(&self) -> Result<bool> {
        self.authorized_current()
    }

    /// Whether the keys kept as authorized are those that are.
    fn authorized_current(&self) -> Result<bool> {
        let differs: bool = self.db.conn().query_row(
            &format!(
                "SELECT EXISTS (SELECT user, key FROM authorized EXCEPT SELECT * FROM ({AUTHORIZED}))
                     OR EXISTS (SELECT * FROM ({AUTHORIZED}) EXCEPT SELECT user, key FROM authorized)"
            ),
            [],
            |row| row.get(0),
        )?;
        Ok(!differs)
    }

    /// Act as a user, so what's seen is what counts for it, or with
    /// None, for everyone.
    pub fn act_as(&self, user: Option<&Link>) {
        if let Ok(mut acting) = self.acting.lock() {
            *acting = user.map(|user| user.multihash().to_bytes());
        }
    }

    /// An account by uid, if it's here.
    pub fn account(&self, uid: u32) -> Result<Option<Account>> {
        type Keys = (Option<Vec<u8>>, Option<Vec<u8>>);
        let row: Option<Keys> = self.db.conn()
            .prepare_cached(
                "SELECT d.multihash, u.multihash FROM accounts a
                 LEFT JOIN multihashes d ON d.id = a.device LEFT JOIN multihashes u ON u.id = a.user WHERE a.uid = ?1",
            )?
            .query_row([uid], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        row.map(|(device, user)| Ok(Account {
            uid,
            device: device.map(|key| link(&KEY_PREFIX, &key)).transpose()?,
            user: user.map(|key| link(&KEY_PREFIX, &key)).transpose()?,
        }))
        .transpose()
    }

    /// Every account here, by uid.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let uids: Vec<u32> = self.db.conn()
            .prepare_cached("SELECT uid FROM accounts ORDER BY uid")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        uids.into_iter().filter_map(|uid| self.account(uid).transpose()).collect()
    }

    /// The key an account signs with here.
    pub fn set_device(&self, uid: u32, device: &Link) -> Result<()> {
        // As it's said each time a repo's opened, which needn't write
        if self.account(uid)?.is_some_and(|account| account.device.as_ref() == Some(device)) {
            return Ok(());
        }
        self.set_account(uid, "device", device)
    }

    /// Make `root` an account's user, in place of any other: joining a
    /// user's mesh.
    pub fn set_user(&self, uid: u32, root: &Link) -> Result<()> {
        self.set_account(uid, "user", root)
    }

    fn set_account(&self, uid: u32, column: &str, key: &Link) -> Result<()> {
        if !crate::keys::is_user(key) {
            return Err(Error::Invalid { store: NAME, reason: format!("{key} isn't a key or a user's name") });
        }
        self.db.atomically(|| {
            let key = self.db.intern(key.multihash())?;
            self.db.conn().execute(
                &format!("INSERT INTO accounts (uid, {column}) VALUES (?1, ?2) ON CONFLICT (uid) DO UPDATE SET {column} = excluded.{column}"),
                params![uid, key],
            )?;
            if self.reauthorize()? {
                self.rebuild_kept()?;
            }
            Ok(())
        })
    }

    /// Whether a claim, by multihash, is another account's to tell, not
    /// the account `uid`'s mesh: a sign by another account's keys here, or
    /// a claim signed, but only by them. What the host's users say through
    /// one node stays theirs.
    pub fn withheld(&self, key: Key<'_>, uid: u32) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "WITH others (key) AS (
                     SELECT device FROM accounts WHERE uid != ?2 AND device IS NOT NULL
                     UNION SELECT user FROM accounts WHERE uid != ?2 AND user IS NOT NULL
                     EXCEPT SELECT device FROM accounts WHERE uid = ?2 AND device IS NOT NULL
                     EXCEPT SELECT user FROM accounts WHERE uid = ?2 AND user IS NOT NULL
                 ),
                 this (id, kind, key) AS (
                     SELECT c.id, c.kind, ck.key FROM claims c JOIN claim_keys ck ON ck.claim = c.id
                     JOIN multihashes m ON m.id = ck.key WHERE m.multihash = ?1
                 )
                 SELECT EXISTS (SELECT 1 FROM this JOIN sign_claims s ON s.id = this.id WHERE s.by IN others)
                     OR EXISTS (
                         SELECT 1 FROM this WHERE this.kind != 'sign'
                         AND EXISTS (SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim WHERE st.target = this.key)
                         AND NOT EXISTS (
                             SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim
                             WHERE st.target = this.key AND sg.by NOT IN others
                         )
                     )",
            )?
            .query_row(params![key.to_bytes(), uid], |row| row.get(0))?)
    }

    /// Whether the acting user, or with none, anyone, has authorized a
    /// key.
    pub fn authorized(&self, key: &Link) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(concat!(
                "SELECT 1 FROM authorized a JOIN multihashes m ON m.id = a.key
                 WHERE m.multihash = ?1 AND (acting_user() IS NULL OR a.user = ", acting!(), ")",
            ))?
            .exists([key.multihash().to_bytes()])?)
    }

    /// Every key the acting user has certified, or anyone has, with
    /// none, and whether it's authorized now.
    pub fn devices(&self) -> Result<Vec<(Link, bool)>> {
        let rows: Vec<(Vec<u8>, Vec<u8>, bool)> = self.db.conn()
            .prepare_cached(concat!(
                "SELECT DISTINCT t.prefix, m.multihash, t.target IN (
                     SELECT key FROM authorized WHERE acting_user() IS NULL OR user = ", acting!(), "
                 ) FROM claims d
                 JOIN claim_targets t ON t.claim = d.id JOIN multihashes m ON m.id = t.target JOIN claim_keys dk ON dk.claim = d.id
                 WHERE d.kind = 'device' AND EXISTS (
                     SELECT 1 FROM claim_targets rt JOIN sign_claims rs ON rs.id = rt.claim
                     WHERE rt.target = dk.key AND (acting_user() IS NULL OR rs.by = ", acting!(), "
                         OR rs.by IN (SELECT key FROM user_roots WHERE user = ", acting!(), "))
                 ) ORDER BY m.multihash",
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(prefix, multihash, ok)| Ok((link(&prefix, &multihash)?, ok))).collect()
    }

    /// The user claims a key speaks through as a first root, signed by it:
    /// one, or none; more is a copy of the key at work, since a user is
    /// made once.
    pub fn firsts(&self, root: &Link) -> Result<Vec<crate::claim::User>> {
        let ids: Vec<Id> = self.db.conn()
            .prepare_cached(
                "SELECT c.id FROM root_chain r JOIN claims c ON c.claim = r.event AND c.kind = 'user' JOIN multihashes k ON k.id = r.key
                 WHERE k.multihash = ?1 ORDER BY c.claim",
            )?
            .query_map([root.multihash().to_bytes()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.into_iter()
            .map(|id| match self.claim(id, "user")? {
                Claim::User(user) => Ok(user),
                _ => Err(Error::Invalid { store: NAME, reason: "a user claim that isn't one".into() }),
            })
            .collect()
    }

    /// The first event of a user named by one, if it's here.
    pub fn first_event(&self, user: &Link) -> Result<Option<crate::claim::User>> {
        let id: Option<Id> = self.db.conn()
            .prepare_cached("SELECT c.id FROM claims c JOIN multihashes m ON m.id = c.claim WHERE m.multihash = ?1 AND c.kind = 'user'")?
            .query_row([user.multihash().to_bytes()], |r| r.get(0))
            .optional()?;
        id.map(|id| match self.claim(id, "user")? {
            Claim::User(first) => Ok(first),
            _ => Err(Error::Invalid { store: NAME, reason: "a user claim that isn't one".into() }),
        })
        .transpose()
    }

    /// The keys that name a user: itself, if it's a key, and every root key
    /// it's had, if it's named by a first event. Only the latest signs as
    /// its root (see `signing_root`).
    pub fn roots_of(&self, user: &Link) -> Result<Vec<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT k.multihash FROM user_keys r JOIN multihashes u ON u.id = r.user JOIN multihashes k ON k.id = r.key
                 WHERE u.multihash = ?1 ORDER BY k.multihash",
            )?
            .query_map([user.multihash().to_bytes()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut roots: Vec<Link> = crate::keys::is_key(user).then(|| user.clone()).into_iter().collect();
        for multihash in rows {
            roots.push(link(&KEY_PREFIX, &multihash)?);
        }
        Ok(roots)
    }

    /// The key a user named by a first event signs with as root now: the
    /// latest of their roots, which no rotation that counts follows.
    pub fn signing_root(&self, user: &Link) -> Result<Option<Link>> {
        let row: Option<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT k.multihash FROM user_roots r JOIN multihashes u ON u.id = r.user JOIN multihashes k ON k.id = r.key
                 WHERE u.multihash = ?1",
            )?
            .query_row([user.multihash().to_bytes()], |r| r.get(0))
            .optional()?;
        row.map(|multihash| link(&KEY_PREFIX, &multihash)).transpose()
    }

    /// The latest root event of a user named by a first event that
    /// counts, and the hidden name of the key it commits to: what a
    /// rotation follows, signed by that key.
    pub fn latest_event(&self, user: &Link) -> Result<Option<(Link, Link)>> {
        let row: Option<(Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached(
                "SELECT ev.multihash, nx.multihash FROM root_chain r JOIN multihashes u ON u.id = r.user
                 JOIN root_events e ON e.id = (SELECT id FROM claims WHERE claim = r.event)
                 JOIN multihashes ev ON ev.id = r.event JOIN multihashes nx ON nx.id = e.next
                 WHERE u.multihash = ?1 AND NOT EXISTS (SELECT 1 FROM root_chain s WHERE s.prior = r.event)",
            )?
            .query_row([user.multihash().to_bytes()], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        row.map(|(event, next)| Ok((claim_link(&event)?, link(&KEY_PREFIX, &next)?))).transpose()
    }

    /// The user whose first event speaks through this key, if one does:
    /// the user it stands for wherever it's named, whether it's their root
    /// now or was.
    pub fn user_of_root(&self, key: &Link) -> Result<Option<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT u.multihash FROM user_keys r JOIN multihashes u ON u.id = r.user JOIN multihashes k ON k.id = r.key
                 WHERE k.multihash = ?1 ORDER BY u.multihash",
            )?
            .query_map([key.multihash().to_bytes()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        // A key that speaks for two users has been copied: it stands for
        // neither
        match rows.as_slice() {
            [one] => Ok(Some(link(&KEY_PREFIX, one)?)),
            _ => Ok(None),
        }
    }

    /// The claims shared with a user, as `Catalog::as_guest` says, by
    /// multihash: sets and serve claims that count in views of anchors they
    /// may read, and those for their own views; tombs of those on anchors
    /// they may read; and the signs of all those.
    pub fn guest_claims(&self, guest: &Link) -> Result<Vec<Multihash>> {
        let sql = format!(
            "WITH g (id) AS (SELECT id FROM multihashes WHERE multihash = ?1),
             sets (key) AS (
                 SELECT ck.key FROM set_claims s JOIN claims c ON c.id = s.id JOIN claim_targets t ON t.claim = c.id
                 JOIN claim_keys ck ON ck.claim = c.id
                 WHERE {shared}
             ),
             serves (key) AS (
                 SELECT ck.key FROM serve_claims s JOIN claims c ON c.id = s.id JOIN claim_targets t ON t.claim = c.id
                 JOIN claim_keys ck ON ck.claim = c.id
                 WHERE {shared}
             ),
             tombs (key) AS (
                 SELECT kk.key FROM claims k JOIN claim_keys kk ON kk.claim = k.id JOIN claim_targets x ON x.claim = k.id
                 JOIN claim_keys tk ON tk.key = x.target JOIN claims tc ON tc.id = tk.claim AND tc.kind IN ('set', 'serve')
                 JOIN claim_targets t ON t.claim = tc.id
                 WHERE k.kind = 'tomb' AND EXISTS (
                     SELECT 1 FROM anchor_access ar WHERE ar.anchor = t.target AND ar.user = (SELECT id FROM g) AND ar.command = 'read')
             ),
             claimed (key) AS (SELECT key FROM sets UNION SELECT key FROM serves UNION SELECT key FROM tombs)
             SELECT DISTINCT m.multihash FROM (
                 SELECT key FROM claimed
                 UNION SELECT sk.key FROM claimed JOIN claim_targets st ON st.target = claimed.key
                     JOIN sign_claims sg ON sg.id = st.claim JOIN claim_keys sk ON sk.claim = sg.id
             ) x JOIN multihashes m ON m.id = x.key ORDER BY m.multihash",
            shared = shared_with("c", "s", "t", "(SELECT id FROM g)"),
        );
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(&sql)?
            .query_map([guest.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|multihash| decode_key(NAME, multihash)).collect()
    }

    /// The users who share a view of an anchor with this one, either way.
    pub fn related(&self, user: &Link) -> Result<Vec<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "WITH u (id) AS (SELECT id FROM multihashes WHERE multihash = ?1)
                 SELECT DISTINCT m.multihash FROM (
                     SELECT user AS who FROM anchor_access WHERE owner = (SELECT id FROM u)
                     UNION SELECT owner FROM anchor_access WHERE user = (SELECT id FROM u)
                 ) r JOIN multihashes m ON m.id = r.who WHERE r.who != (SELECT id FROM u) ORDER BY m.multihash",
            )?
            .query_map([user.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|multihash| link(&KEY_PREFIX, &multihash)).collect()
    }

    /// Whether a user has authorized a key: its own, or one it certified
    /// and hasn't revoked, if it's one of the users here or the mesh's.
    pub fn authorizes(&self, user: &Link, key: &Link) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM authorized a JOIN multihashes k ON k.id = a.key JOIN multihashes u ON u.id = a.user
                 WHERE k.multihash = ?1 AND u.multihash = ?2",
            )?
            .exists(params![key.multihash().to_bytes(), user.multihash().to_bytes()])?)
    }

    /// Every key these users have certified, revoked or not.
    pub fn certified_by(&self, users: &[Link]) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(CERTIFIED_BY)?;
        let mut keys = Vec::new();
        for user in users {
            let rows: Vec<(Vec<u8>, Vec<u8>)> = stmt.query_map([user.multihash().to_bytes()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (prefix, multihash) in rows {
                keys.push(link(&prefix, &multihash)?);
            }
        }
        Ok(keys)
    }

    /// The CIDs of claims, other than signs and certificates, which a key
    /// signed in its sign `cutoff` or one before it in its chain, and
    /// which no other authorized key has signed: what revoking it would
    /// leave unsigned, unless it's signed again.
    pub fn signed_only_by(&self, key: &Link, cutoff: &Link) -> Result<Vec<Link>> {
        let chain = self.chain(key, cutoff)?.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        let chain = format!("[{chain}]");
        self.claims_where(
            "c.kind NOT IN ('sign', 'device')
             AND EXISTS (
                 SELECT 1 FROM claim_targets st JOIN claims sc ON sc.id = st.claim
                 WHERE st.target = ck.key AND sc.claim IN (SELECT value FROM json_each(?2)))
             AND NOT EXISTS (
                 SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim JOIN multihashes b ON b.id = sg.by
                 JOIN authorized au ON au.key = sg.by
                 WHERE st.target = ck.key AND b.multihash != ?1
                     AND (acting_user() IS NULL OR au.user = (SELECT id FROM multihashes WHERE multihash = acting_user())))",
            &[&key.multihash().to_bytes(), &chain],
        )
    }

    /// The CIDs of claims, other than signs, which a key signed in one of
    /// its signs `cutoffs` or one before it in its chain, one for each fork:
    /// what a rotation's new root signs again for the old.
    pub fn signed_in_chains(&self, key: &Link, cutoffs: &[Link]) -> Result<Vec<Link>> {
        let mut ids = Vec::new();
        for cutoff in cutoffs {
            ids.extend(self.chain(key, cutoff)?);
        }
        ids.sort_unstable();
        ids.dedup();
        let chain = format!("[{}]", ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
        self.claims_where(
            "c.kind != 'sign' AND EXISTS (
                 SELECT 1 FROM claim_targets st JOIN claims sc ON sc.id = st.claim
                 WHERE st.target = ck.key AND sc.claim IN (SELECT value FROM json_each(?1)))",
            &[&chain],
        )
    }

    /// The signs a key made last, here: one for each fork of its chain.
    pub fn sign_heads(&self, key: &Link) -> Result<Vec<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT m.multihash FROM sign_claims s JOIN claims c ON c.id = s.id JOIN multihashes m ON m.id = c.claim
                 JOIN multihashes b ON b.id = s.by
                 WHERE b.multihash = ?1 AND NOT EXISTS (SELECT 1 FROM sign_claims n WHERE n.by = s.by AND n.prev = c.claim)
                     AND NOT EXISTS (SELECT 1 FROM sign_stubs n WHERE n.by = s.by AND n.prev = c.claim)
                 UNION
                 SELECT m.multihash FROM sign_stubs s JOIN multihashes m ON m.id = s.sign JOIN multihashes b ON b.id = s.by
                 WHERE b.multihash = ?1 AND NOT EXISTS (SELECT 1 FROM sign_claims n WHERE n.by = s.by AND n.prev = s.sign)
                     AND NOT EXISTS (SELECT 1 FROM sign_stubs n WHERE n.by = s.by AND n.prev = s.sign)
                 ORDER BY 1",
            )?
            .query_map([key.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|multihash| sign_cid(multihash)).collect()
    }

    /// The CIDs of what it'd cost to revoke a key, signing nothing again:
    /// claims, other than signs and certificates, not retracted, which it's
    /// signed and no other authorized key has.
    pub fn signed_alone_by(&self, key: &Link) -> Result<Vec<Link>> {
        self.claims_where(
            "c.kind NOT IN ('sign', 'device')
             AND EXISTS (
                 SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim JOIN multihashes b ON b.id = sg.by
                 WHERE st.target = ck.key AND b.multihash = ?1)
             AND NOT EXISTS (
                 SELECT 1 FROM claim_targets st JOIN sign_claims sg ON sg.id = st.claim JOIN multihashes b ON b.id = sg.by
                 JOIN authorized au ON au.key = sg.by
                 WHERE st.target = ck.key AND b.multihash != ?1
                     AND (acting_user() IS NULL OR au.user = (SELECT id FROM multihashes WHERE multihash = acting_user())))
             AND NOT EXISTS (
                 SELECT 1 FROM claim_targets x JOIN claims k ON k.id = x.claim WHERE x.target = ck.key AND k.kind = 'tomb')",
            &[&key.multihash().to_bytes()],
        )
    }

    /// The signs a key's other signs follow that aren't here, nor were:
    /// where its chain breaks off, as a node's sent only the signs of what
    /// it holds.
    pub fn sign_gaps(&self, key: &Link) -> Result<Vec<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT m.multihash FROM (
                     SELECT prev FROM sign_claims WHERE by = (SELECT id FROM multihashes WHERE multihash = ?1)
                     UNION SELECT prev FROM sign_stubs WHERE by = (SELECT id FROM multihashes WHERE multihash = ?1)
                 ) s JOIN multihashes m ON m.id = s.prev
                 WHERE NOT EXISTS (SELECT 1 FROM claims c WHERE c.claim = s.prev) AND NOT EXISTS (SELECT 1 FROM sign_stubs t WHERE t.sign = s.prev)
                 ORDER BY m.multihash",
            )?
            .query_map([key.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|multihash| sign_cid(multihash)).collect()
    }

    /// A key's sign `cutoff` and those before it in its chain, by their
    /// multihashes' ids, through those collected.
    fn chain(&self, key: &Link, cutoff: &Link) -> Result<Vec<Id>> {
        let by = self.db.lookup(key.multihash())?;
        let mut current = self.db.lookup(cutoff.multihash())?;
        let mut chain = Vec::new();
        while let Some(id) = current {
            let prev: Option<Option<Id>> = self.db.conn()
                .prepare_cached(
                    "SELECT s.prev FROM claims c JOIN sign_claims s ON s.id = c.id WHERE c.claim = ?1 AND s.by = ?2
                     UNION ALL SELECT prev FROM sign_stubs WHERE sign = ?1 AND by = ?2",
                )?
                .query_row(params![id, by], |row| row.get(0))
                .optional()?;
            let Some(prev) = prev else {
                break;
            };
            chain.push(id);
            current = prev;
        }
        if chain.is_empty() {
            return Err(Error::Invalid { store: NAME, reason: format!("{cutoff} isn't one of {key}'s signs") });
        }
        Ok(chain)
    }

    /// The sign a key made last, here: the latest of its signs no other
    /// of its signs follows, collected or not, or the next would fork the
    /// chain. Each is asked for alone, so the first found, going back from
    /// the last, is all that's read.
    pub fn head(&self, key: &Link) -> Result<Option<Link>> {
        let last = |sql: &str| -> Result<Option<(Id, Vec<u8>)>> {
            Ok(self.db.conn().prepare_cached(sql)?.query_row([key.multihash().to_bytes()], |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
        };
        let here = last(
            "SELECT c.id, m.multihash FROM sign_claims s JOIN claims c ON c.id = s.id JOIN multihashes m ON m.id = c.claim
             JOIN multihashes b ON b.id = s.by
             WHERE b.multihash = ?1 AND NOT EXISTS (SELECT 1 FROM sign_claims n WHERE n.by = s.by AND n.prev = c.claim)
                 AND NOT EXISTS (SELECT 1 FROM sign_stubs n WHERE n.by = s.by AND n.prev = c.claim)
             ORDER BY c.id DESC LIMIT 1",
        )?;
        let gone = last(
            "SELECT s.id, m.multihash FROM sign_stubs s JOIN multihashes m ON m.id = s.sign JOIN multihashes b ON b.id = s.by
             WHERE b.multihash = ?1 AND NOT EXISTS (SELECT 1 FROM sign_claims n WHERE n.by = s.by AND n.prev = s.sign)
                 AND NOT EXISTS (SELECT 1 FROM sign_stubs n WHERE n.by = s.by AND n.prev = s.sign)
             ORDER BY s.id DESC LIMIT 1",
        )?;
        here.max(gone).map(|(_, multihash)| sign_cid(&multihash)).transpose()
    }

    /// Every sign a key made that's here, or was and is collected, in the
    /// order they came.
    pub fn signs_by(&self, key: &Link) -> Result<Vec<Signed>> {
        type Row = (Vec<u8>, Option<Vec<u8>>, i64, i64);
        let rows: Vec<Row> = self.db.conn()
            .prepare_cached(
                "SELECT m.multihash, p.multihash, s.at, s.claims FROM (
                     SELECT c.id, c.claim AS sign, g.at, g.prev, (SELECT count(*) FROM claim_targets t WHERE t.claim = c.id) AS claims
                     FROM sign_claims g JOIN claims c ON c.id = g.id WHERE g.by = (SELECT id FROM multihashes WHERE multihash = ?1)
                     UNION ALL
                     SELECT id, sign, at, prev, 0 FROM sign_stubs WHERE by = (SELECT id FROM multihashes WHERE multihash = ?1)
                 ) s JOIN multihashes m ON m.id = s.sign LEFT JOIN multihashes p ON p.id = s.prev ORDER BY s.id",
            )?
            .query_map([key.multihash().to_bytes()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|(sign, prev, at, count)| Ok(Signed {
                sign: sign_cid(&sign)?,
                prev: prev.map(|prev| sign_cid(&prev)).transpose()?,
                at: u64::try_from(at).unwrap_or_default(),
                claims: usize::try_from(count).unwrap_or_default(),
            }))
            .collect()
    }

    /// The CIDs of the claims matching a condition on `c` and its key `ck`.
    fn claims_where(&self, condition: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Vec<Link>> {
        let rows: Vec<(Id, String, Option<Vec<u8>>)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT c.id, c.kind, m.multihash FROM claims c JOIN claim_keys ck ON ck.claim = c.id
                 LEFT JOIN multihashes m ON m.id = c.claim WHERE {condition} ORDER BY c.id"
            ))?
            .query_map(params, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|(id, kind, multihash)| match multihash {
                Some(multihash) => Ok(crate::cid::AnyCid::V1(Cidv1::new(DAG_CBOR_CODEC, super::decode_key(NAME, &multihash)?))),
                None => Ok(self.claim(id, &kind)?.cid()),
            })
            .collect()
    }

    /// Whether a key has signed a claim, by the claim's CID.
    pub fn signed_by(&self, claim: &Link, key: &Link) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM multihashes c JOIN claim_targets st ON st.target = c.id JOIN sign_claims sg ON sg.id = st.claim
                 JOIN multihashes b ON b.id = sg.by WHERE c.multihash = ?1 AND b.multihash = ?2",
            )?
            .exists([claim.multihash().to_bytes(), key.multihash().to_bytes()])?)
    }

    /// The keys that have signed a claim, by the claim's CID.
    pub fn signers(&self, claim: &Link) -> Result<Vec<Link>> {
        let keys: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT b.multihash FROM multihashes c JOIN claim_targets st ON st.target = c.id JOIN sign_claims sg ON sg.id = st.claim
                 JOIN multihashes b ON b.id = sg.by WHERE c.multihash = ?1 ORDER BY b.multihash",
            )?
            .query_map([claim.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        keys.iter().map(|key| link(&KEY_PREFIX, key)).collect()
    }

    fn sign(&self, id: Id) -> Result<crate::claim::Sign> {
        let (by, at, sig, prev): (Vec<u8>, i64, Vec<u8>, Option<Vec<u8>>) = self.db.conn()
            .prepare_cached(
                "SELECT b.multihash, s.at, s.sig, p.multihash FROM sign_claims s JOIN multihashes b ON b.id = s.by
                 LEFT JOIN multihashes p ON p.id = s.prev WHERE s.id = ?1",
            )?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        let prev = prev.map(|prev| sign_cid(&prev)).transpose()?;
        crate::claim::Sign::from_parts(self.targets(id)?, link(&KEY_PREFIX, &by)?, u64::try_from(at).unwrap_or_default(), prev, sig)
            .ok_or_else(|| Error::Invalid { store: NAME, reason: "a sign of no claims".into() })
    }

    fn group(&self, id: Id) -> Result<Group> {
        let (prefix, into) = self.db.conn()
            .prepare_cached("SELECT g.into_prefix, i.multihash FROM group_claims g JOIN multihashes i ON i.id = g.into_ WHERE g.id = ?1")?
            .query_row([id], pair)?;
        let n: Option<i64> = self.db.conn().prepare_cached("SELECT n FROM group_n WHERE claim = ?1")?.query_row([id], |row| row.get(0)).optional()?;
        Group::new(self.targets(id)?, link(&prefix, &into)?)
            .map(|group| group.again(n.and_then(|n| u64::try_from(n).ok()).unwrap_or_default()))
            .ok_or_else(|| Error::Invalid { store: NAME, reason: "a group with no targets".into() })
    }

    fn targets(&self, id: Id) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT t.prefix, m.multihash FROM claim_targets t JOIN multihashes m ON m.id = t.target WHERE t.claim = ?1",
        )?;
        links(stmt.query_map([id], pair)?)
    }

    fn keep_n(&self, id: Id) -> Result<u64> {
        let n: Option<i64> = self.db.conn()
            .prepare_cached("SELECT n FROM keep_n WHERE claim = ?1")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        Ok(n.and_then(|n| u64::try_from(n).ok()).unwrap_or_default())
    }

    /// The keeps that count pinning something on a device, by its key,
    /// in the order they came here: each one's row, CID and targets.
    pub fn pins_on(&self, device: &Link) -> Result<Vec<(Id, Link, Vec<Link>)>> {
        let (_, multihash) = split(device)?;
        let ids: Vec<Id> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT c.id FROM keep_on o JOIN claims c ON c.id = o.claim
                 WHERE o.device = (SELECT id FROM multihashes WHERE multihash = ?1) AND c.kind = 'keep' AND {LIVE} ORDER BY c.id"
            ))?
            .query_map([multihash.to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.into_iter().map(|id| {
            let claim = self.claim(id, "keep")?;
            Ok((id, claim.cid(), claim.target().to_vec()))
        }).collect()
    }

    /// Every keep that counts pinning something anywhere.
    pub fn pins(&self) -> Result<Vec<Pin>> {
        let rows: Vec<(Id, bool)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT c.id, c.id IN (SELECT claim FROM pin_refused) FROM claims c
                 WHERE c.kind = 'keep' AND c.id IN (SELECT claim FROM keep_on) AND {LIVE} ORDER BY c.id"
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(id, refused)| Ok(Pin { targets: self.targets(id)?, on: self.keep_on(id)?, refused })).collect()
    }

    /// Say which of this machine's pins it won't hold, by their rows: none
    /// but these.
    pub fn refuse_pins(&self, ids: &[Id]) -> Result<()> {
        let conn = self.db.conn();
        let had: Vec<Id> = conn.prepare_cached("SELECT claim FROM pin_refused ORDER BY claim")?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        if had == ids {
            return Ok(());
        }
        conn.execute("DELETE FROM pin_refused", [])?;
        for id in ids {
            conn.prepare_cached("INSERT OR IGNORE INTO pin_refused (claim) VALUES (?1)")?.execute([id])?;
        }
        Ok(())
    }

    fn keep_on(&self, id: Id) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT o.prefix, m.multihash FROM keep_on o JOIN multihashes m ON m.id = o.device WHERE o.claim = ?1",
        )?;
        links(stmt.query_map([id], pair)?)
    }

    fn keep_copies(&self, id: Id) -> Result<Option<u64>> {
        let copies: Option<i64> = self.db.conn()
            .prepare_cached("SELECT copies FROM keep_copies WHERE claim = ?1")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        Ok(copies.and_then(|copies| u64::try_from(copies).ok()))
    }

    /// Whether a tomb retracts a claim, by its CID.
    pub fn retracted(&self, claim: &Link) -> Result<bool> {
        self.tombstoned(claim.multihash())
    }

    /// The claim in a row, by its type.
    fn claim(&self, id: Id, kind: &str) -> Result<Claim> {
        match kind {
            "group" => self.group(id).map(Claim::Group),
            "keep" => Keep::new(self.targets(id)?)
                .map(|keep| Claim::Keep(keep.again(self.keep_n(id).unwrap_or_default()).with_copies(self.keep_copies(id).unwrap_or_default()).on(self.keep_on(id).unwrap_or_default())))
                .ok_or_else(|| Error::Invalid { store: NAME, reason: "a keep with no targets".into() }),
            "set" => self.set(id).map(Claim::Set),
            "tomb" => self.tomb(id).map(Claim::Tomb),
            "sign" => self.sign(id).map(Claim::Sign),
            "device" => crate::claim::Device::new(self.targets(id)?)
                .map(Claim::Device)
                .ok_or_else(|| Error::Invalid { store: NAME, reason: "a device claim of no keys".into() }),
            // 0.4.0's commitments, which no repo but a test's ever held
            "next" => Err(Error::Invalid { store: NAME, reason: "a next claim, which a user claim's commitment replaced".into() }),
            "user" | "rotate" => {
                let data: Vec<u8> = self.db.conn().prepare_cached("SELECT data FROM user_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
                Claim::parse(&data)
                    .filter(|claim| claim.kind() == kind)
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: format!("a {kind} claim that isn't one") })
            },
            "lost" => {
                let at: i64 = self.db.conn().prepare_cached("SELECT at FROM lost_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
                crate::claim::Lost::new(self.targets(id)?, u64::try_from(at).unwrap_or_default())
                    .map(Claim::Lost)
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: "a lost claim of nothing".into() })
            },
            "grant" => {
                let data: Vec<u8> = self.db.conn().prepare_cached("SELECT data FROM grant_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
                Claim::parse(&data)
                    .filter(|claim| matches!(claim, Claim::Grant(_)))
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: "a grant that isn't one".into() })
            },
            "serve" => {
                let data: Vec<u8> = self.db.conn().prepare_cached("SELECT data FROM serve_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
                Claim::parse(&data)
                    .filter(|claim| matches!(claim, Claim::Serve(_)))
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: "a serve claim that isn't one".into() })
            },
            "same" => {
                let lens: Option<String> = self.db.conn().prepare_cached("SELECT lens FROM same_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
                crate::claim::Same::new(self.targets(id)?, lens)
                    .map(Claim::Same)
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: "a same claim of one target".into() })
            },
            "name" => {
                let (name, n): (String, i64) = self.db.conn().prepare_cached("SELECT name, n FROM name_claims WHERE id = ?1")?.query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                crate::claim::Name::new(self.targets(id)?, name)
                    .map(|named| Claim::Name(named.again(u64::try_from(n).unwrap_or_default())))
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: "a name claim of no targets".into() })
            },
            "public" => {
                let (mode, n): (String, i64) = self.db.conn().prepare_cached("SELECT mode, n FROM public_claims WHERE id = ?1")?.query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                crate::claim::Public::new(self.targets(id)?, mode)
                    .map(|public| Claim::Public(public.again(u64::try_from(n).unwrap_or_default())))
                    .ok_or_else(|| Error::Invalid { store: NAME, reason: "a public claim of no targets".into() })
            },
            "attr" => self.attr(id).map(Claim::Attr),
            "derive" => self.derive(id).map(Claim::Derive),
            _ => Err(Error::Invalid { store: NAME, reason: format!("a claim of kind {kind}") }),
        }
    }

    fn set(&self, id: Id) -> Result<Set> {
        let (prefix, value, at, after, owner): (Vec<u8>, Vec<u8>, i64, bool, Option<Vec<u8>>) = self.db.conn()
            .prepare_cached(
                "SELECT s.value_prefix, v.multihash, s.at, s.after, o.multihash FROM set_claims s JOIN multihashes v ON v.id = s.value
                 LEFT JOIN multihashes o ON o.id = s.owner WHERE s.id = ?1",
            )?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?;
        let owner = owner.map(|owner| link(&KEY_PREFIX, &owner)).transpose()?;
        let prev = if after { Some(self.set_prev(id)?) } else { None };
        let wrote: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached("SELECT path FROM set_wrote WHERE claim = ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Set::new(self.targets(id)?, link(&prefix, &value)?, u64::try_from(at).unwrap_or_default())
            .map(|set| set.after(prev).wrote(wrote).for_view(owner))
            .ok_or_else(|| Error::Invalid { store: NAME, reason: "a set with no targets".into() })
    }

    fn set_prev(&self, id: Id) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT p.prefix, m.multihash FROM set_prev p JOIN multihashes m ON m.id = p.prev WHERE p.claim = ?1",
        )?;
        links(stmt.query_map([id], pair)?)
    }

    /// Look at a user's view of an anchor, if `anchor` is one (see
    /// `claim::view`), while `f` does, with the anchor it's of; or else at
    /// the acting user's, with the anchor itself.
    fn viewing<T>(&self, anchor: Key<'_>, f: impl FnOnce(Key<'_>) -> Result<T>) -> Result<T> {
        let cid = Link::V1(Cidv1::new(DAG_CBOR_CODEC, super::owned(anchor)?));
        let Some((of, owner)) = crate::claim::viewed(&cid) else {
            return f(anchor);
        };
        let before = self.viewing.lock().ok().and_then(|mut viewing| viewing.replace(owner.multihash().to_bytes()));
        let result = f(of.multihash());
        if let Ok(mut viewing) = self.viewing.lock() {
            *viewing = before;
        }
        result
    }

    /// An anchor's heads, in the view looked at: the sets that count which
    /// no other replaces, as (set, value, at), by `at`, the value's
    /// multihash, and the set's. More than one is a fork, to be merged. A
    /// user's view of an anchor (see `claim::view`) is theirs, if the acting
    /// user may read it, and nothing otherwise.
    pub fn heads(&self, anchor: Key<'_>) -> Result<Vec<(Link, Link, u64)>> {
        self.viewing(anchor, |anchor| self.heads_here(anchor))
    }

    /// Every set of an anchor that counts, as `heads` looks: see `sets_here`.
    pub fn sets(&self, anchor: Key<'_>) -> Result<Vec<super::SetOf>> {
        self.viewing(anchor, |anchor| self.sets_here(anchor))
    }

    /// What each set of an anchor that counts wrote, as `heads` looks.
    pub fn wrote(&self, anchor: Key<'_>) -> Result<Vec<(Link, Vec<u8>)>> {
        self.viewing(anchor, |anchor| self.wrote_here(anchor))
    }

    /// What an anchor is now, as `heads` looks: see `value_of_here`.
    pub fn value_of(&self, anchor: Key<'_>) -> Result<Option<Link>> {
        self.viewing(anchor, |anchor| self.value_of_here(anchor))
    }

    /// Every set of an anchor that counts, as `heads` looks, as (at, value).
    pub fn history(&self, anchor: Key<'_>) -> Result<Vec<(u64, Link)>> {
        self.viewing(anchor, |anchor| self.history_here(anchor))
    }

    /// Whether the acting user may set a user's view of an anchor, if
    /// `anchor` is one: it's theirs, or they've been given `/anchor/write`
    /// on it. Their own view of any anchor, they may.
    pub fn may_write(&self, anchor: &Link) -> Result<bool> {
        let Some((of, owner)) = crate::claim::viewed(anchor) else {
            return Ok(true);
        };
        if self.acting().as_deref().is_none_or(|acting| acting == owner.multihash().to_bytes()) {
            return Ok(true);
        }
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM anchor_access a JOIN multihashes o ON o.id = a.owner JOIN multihashes n ON n.id = a.anchor
                 JOIN multihashes u ON u.id = a.user
                 WHERE o.multihash = ?1 AND n.multihash = ?2 AND u.multihash = acting_user() AND a.command = 'write'",
            )?
            .exists(params![owner.multihash().to_bytes(), of.multihash().to_bytes()])?)
    }

    /// The multihash of the user this acts for, if it acts for one.
    pub fn acting(&self) -> Option<Vec<u8>> {
        self.acting.lock().ok().and_then(|acting| acting.clone())
    }

    /// Whether `user` may read, and may write, `owner`'s view of `anchor`:
    /// both, if it's theirs; otherwise as grants on it say.
    pub fn access(&self, owner: &Link, anchor: &Link, user: &Link) -> Result<(bool, bool)> {
        if owner.multihash() == user.multihash() {
            return Ok((true, true));
        }
        let commands: Vec<String> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT a.command FROM anchor_access a JOIN multihashes o ON o.id = a.owner JOIN multihashes n ON n.id = a.anchor
                 JOIN multihashes u ON u.id = a.user
                 WHERE o.multihash = ?1 AND n.multihash = ?2 AND u.multihash = ?3",
            )?
            .query_map(params![owner.multihash().to_bytes(), anchor.multihash().to_bytes(), user.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok((commands.iter().any(|command| command == "read"), commands.iter().any(|command| command == "write")))
    }

    /// Whether the acting user may see a user's view of an anchor, if
    /// `anchor` is one: it's theirs, or they've been given `/anchor/read`.
    pub fn may_read(&self, anchor: &Link) -> Result<bool> {
        let Some((of, owner)) = crate::claim::viewed(anchor) else {
            return Ok(true);
        };
        if self.acting().as_deref().is_none_or(|acting| acting == owner.multihash().to_bytes()) {
            return Ok(true);
        }
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM anchor_access a JOIN multihashes o ON o.id = a.owner JOIN multihashes n ON n.id = a.anchor
                 JOIN multihashes u ON u.id = a.user
                 WHERE o.multihash = ?1 AND n.multihash = ?2 AND u.multihash = acting_user() AND a.command = 'read'",
            )?
            .exists(params![owner.multihash().to_bytes(), of.multihash().to_bytes()])?)
    }

    /// Whether a key the user authorized signed a claim.
    pub fn signed_by_user(&self, claim: &Link, user: &Link) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM multihashes m JOIN claim_targets st ON st.target = m.id JOIN sign_claims sg ON sg.id = st.claim
                 JOIN multihashes u ON u.multihash = ?2
                 WHERE m.multihash = ?1 AND (sg.by = u.id OR EXISTS (SELECT 1 FROM authorized au WHERE au.key = sg.by AND au.user = u.id))",
            )?
            .exists(params![claim.multihash().to_bytes(), user.multihash().to_bytes()])?)
    }

    /// Note a view of an anchor linked to here (see `claim::view`), so what
    /// links to it reaches what it is.
    pub fn note_view(&self, view: &Link) -> Result<()> {
        let Some((anchor, owner)) = crate::claim::viewed(view) else {
            return Ok(());
        };
        self.db.conn()
            .prepare_cached("INSERT OR IGNORE INTO anchor_views (view, anchor, owner) VALUES (?1, ?2, ?3)")?
            .execute(params![self.db.intern(view.multihash())?, self.db.intern(anchor.multihash())?, self.db.intern(owner.multihash())?])?;
        Ok(())
    }

    /// Put who may read and write users' views of anchors, as the grants
    /// worked out say, in place of what was: with, for those write's been
    /// taken from, the sets of theirs that stand, and before them.
    pub fn set_access(&self, shares: &[crate::grants::Share], users: &[Link]) -> Result<()> {
        use crate::claim::covers;
        let conn = self.db.conn();
        let before: Vec<Id> = conn.prepare_cached("SELECT key FROM mesh_users ORDER BY key")?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut after = users.iter().map(|user| self.db.intern(user.multihash())).collect::<Result<Vec<Id>>>()?;
        after.sort_unstable();
        after.dedup();
        if before != after {
            conn.execute_batch("DELETE FROM mesh_users")?;
            for user in &after {
                conn.prepare_cached("INSERT INTO mesh_users (key) VALUES (?1)")?.execute([user])?;
            }
            if self.reauthorize()? {
                self.rebuild_kept()?;
            }
        }
        conn.execute_batch("DELETE FROM anchor_access; DELETE FROM anchor_stood;")?;
        for share in shares {
            let (owner, anchor, user) = (self.db.intern(share.owner.multihash())?, self.db.intern(share.anchor.multihash())?, self.db.intern(share.user.multihash())?);
            for (command, name) in [(crate::grants::READ, "read"), (crate::grants::WRITE, "write")] {
                if share.held.iter().any(|held| covers(held, command)) {
                    conn.prepare_cached("INSERT OR IGNORE INTO anchor_access (owner, anchor, user, command) VALUES (?1, ?2, ?3, ?4)")?
                        .execute(params![owner, anchor, user, name])?;
                }
            }
            // What stands, and every set before it
            let mut pending: Vec<Id> = Vec::new();
            for set in &share.stands {
                pending.push(self.db.intern(set.multihash())?);
            }
            let mut seen = std::collections::HashSet::new();
            while let Some(set) = pending.pop() {
                if !seen.insert(set) {
                    continue;
                }
                conn.prepare_cached("INSERT OR IGNORE INTO anchor_stood (owner, anchor, user, claim) VALUES (?1, ?2, ?3, ?4)")?
                    .execute(params![owner, anchor, user, set])?;
                let before: Vec<Id> = conn
                    .prepare_cached("SELECT p.prev FROM claim_keys k JOIN set_prev p ON p.claim = k.claim WHERE k.key = ?1")?
                    .query_map([set], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                pending.extend(before);
            }
        }
        Ok(())
    }

    /// An anchor's heads: the sets that count which no other replaces, as
    /// (set, value, at), by `at`, the value's multihash, and the set's. More than
    /// one is a fork, to be merged.
    ///
    /// Which count is asked once a set, and which are replaced worked out
    /// here, as `anchor_values` says: asking the view whether each set's
    /// replaced asks again whether each that might replace it counts.
    fn heads_here(&self, anchor: Key<'_>) -> Result<Vec<(Link, Link, u64)>> {
        type Row = (Id, Id, Vec<u8>, Vec<u8>, Vec<u8>, i64, bool);
        let counting: Vec<Row> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT c.id, ck.key, k.multihash, s.value_prefix, v.multihash, s.at, s.after FROM multihashes m
                 JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim
                 JOIN set_claims s ON s.id = c.id
                 JOIN multihashes v ON v.id = s.value
                 JOIN claim_keys ck ON ck.claim = c.id
                 JOIN multihashes k ON k.id = ck.key
                 WHERE m.multihash = ?1 AND {}
                 ORDER BY s.at, v.multihash, k.multihash",
                here("c", "s", "t"),
            ))?
            .query_map([anchor.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let ids: std::collections::HashSet<Id> = counting.iter().map(|row| row.0).collect();
        // What the sets that count say they replace, by the replaced's key
        let replaced: std::collections::HashSet<Id> = self.db.conn()
            .prepare_cached(
                "SELECT p.claim, p.prev FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN set_prev p ON p.claim = t.claim
                 WHERE m.multihash = ?1",
            )?
            .query_map([anchor.to_bytes()], |row| Ok((row.get::<_, Id>(0)?, row.get::<_, Id>(1)?)))?
            .filter_map(|row| row.map(|(claim, prev)| ids.contains(&claim).then_some(prev)).transpose())
            .collect::<rusqlite::Result<_>>()?;
        // An older build's set replaces every set before it, by `at` and
        // then the value's multihash: so whatever's before the latest
        let latest_older = counting.iter().filter(|row| !row.6).map(|row| (row.5, &row.4)).max();
        counting
            .iter()
            .filter(|row| !replaced.contains(&row.1) && latest_older.is_none_or(|latest| latest <= (row.5, &row.4)))
            .map(|(_, _, key, prefix, value, at, _)| Ok((claim_link(key)?, link(prefix, value)?, u64::try_from(*at).unwrap_or_default())))
            .collect()
    }

    /// Every set of an anchor that counts, as (set, value, at, prev), by
    /// `at`, the value's multihash, and the set's: its history, as a graph,
    /// in the same order wherever it is.
    fn sets_here(&self, anchor: Key<'_>) -> Result<Vec<super::SetOf>> {
        let ids: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT c.id, k.multihash FROM multihashes m
                 JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim
                 JOIN set_claims s ON s.id = c.id
                 JOIN multihashes v ON v.id = s.value
                 JOIN claim_keys ck ON ck.claim = c.id
                 JOIN multihashes k ON k.id = ck.key
                 WHERE m.multihash = ?1 AND {}
                 ORDER BY s.at, v.multihash, k.multihash",
                here("c", "s", "t"),
            ))?
            .query_map([anchor.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        ids.into_iter()
            .map(|(id, key)| {
                let set = self.set(id)?;
                Ok((claim_link(&key)?, set.value().clone(), set.at(), set.prev().map(<[Link]>::to_vec)))
            })
            .collect()
    }

    /// The paths each set of an anchor that counts says it wrote, by the
    /// set's CID, for those that say any.
    fn wrote_here(&self, anchor: Key<'_>) -> Result<Vec<(Link, Vec<u8>)>> {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT k.multihash, w.path FROM multihashes m
                 JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim
                 JOIN set_claims s ON s.id = c.id
                 JOIN set_wrote w ON w.claim = c.id
                 JOIN claim_keys ck ON ck.claim = c.id
                 JOIN multihashes k ON k.id = ck.key
                 WHERE m.multihash = ?1 AND {}",
                here("c", "s", "t"),
            ))?
            .query_map([anchor.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(key, path)| Ok((claim_link(&key)?, path))).collect()
    }

    /// What an anchor is now, if any set says: its latest head. Where it's
    /// forked, the catalog merges its heads.
    fn value_of_here(&self, anchor: Key<'_>) -> Result<Option<Link>> {
        let row: Option<(Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached(
                "SELECT a.prefix, v.multihash FROM multihashes m
                 JOIN anchor_values a ON a.anchor = m.id JOIN multihashes v ON v.id = a.value
                 WHERE m.multihash = ?1
                 ORDER BY a.at DESC, v.multihash DESC LIMIT 1",
            )?
            .query_row([anchor.to_bytes()], pair)
            .optional()?;
        row.map(|(prefix, value)| link(&prefix, &value)).transpose()
    }

    /// Every anchor some set that counts says is something, with what: its
    /// latest head, where it's forked.
    ///
    /// Each is asked of by itself, as `heads_here` does, since the view of
    /// them all asks of each set whether each that might replace it counts:
    /// 2.4 s for 81 anchors of 2,100 sets.
    pub fn anchors(&self) -> Result<Vec<(Link, Link)>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT DISTINCT t.prefix, m.multihash FROM set_claims s
             JOIN claim_targets t ON t.claim = s.id JOIN multihashes m ON m.id = t.target
             ORDER BY m.multihash",
        )?;
        let mut anchors = Vec::new();
        for anchor in links(stmt.query_map([], pair)?)? {
            if let Some((_, value, _)) = self.heads_here(anchor.multihash())?.pop() {
                anchors.push((anchor, value));
            }
        }
        Ok(anchors)
    }

    /// Every set of an anchor that counts, as (at, value), oldest first.
    fn history_here(&self, anchor: Key<'_>) -> Result<Vec<(u64, Link)>> {
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "SELECT s.at, s.value_prefix, v.multihash FROM multihashes m
             JOIN claim_targets t ON t.target = m.id
             JOIN claims c ON c.id = t.claim
             JOIN set_claims s ON s.id = c.id
             JOIN multihashes v ON v.id = s.value
             WHERE m.multihash = ?1 AND {}
             ORDER BY s.at, v.multihash",
            here("c", "s", "t"),
        ))?;
        let rows = stmt.query_map([anchor.to_bytes()], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, Vec<u8>>(2)?)))?;
        rows.map(|row| {
            let (at, prefix, value) = row?;
            Ok((u64::try_from(at).unwrap_or_default(), link(&prefix, &value)?))
        })
        .collect()
    }

    fn tomb(&self, id: Id) -> Result<Tomb> {
        Tomb::new(self.targets(id)?).ok_or_else(|| Error::Invalid { store: NAME, reason: "a tomb with no targets".into() })
    }

    /// A precipitated claim, by its multihash.
    /// What kind of claim a precipitated one is (`Claim::kind`), from its
    /// row, without rebuilding it.
    pub fn kind(&self, key: Key<'_>) -> Result<Option<String>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(None);
        };
        Ok(self.db.conn().prepare_cached("SELECT kind FROM claims WHERE claim = ?1")?.query_row([id], |r| r.get(0)).optional()?)
    }

    fn load(&self, key: Key<'_>) -> Result<Option<Claim>> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(None);
        };
        let row = self.db.conn()
            .prepare_cached("SELECT id, kind FROM claims WHERE claim = ?1")?
            .query_row([id], |r| Ok((r.get::<_, Id>(0)?, r.get::<_, String>(1)?)))
            .optional()?;
        row.map(|(id, kind)| self.claim(id, &kind)).transpose()
    }

    /// The row of a dissolved claim, which has a single target, found by
    /// what it says.
    fn find_dissolved(&self, claim: &Claim) -> Result<Option<Id>> {
        let [target] = claim.target() else {
            return Ok(None);
        };
        let (prefix, multihash) = split(target)?;
        let Some(target) = self.db.lookup(multihash.as_ref())? else {
            return Ok(None);
        };
        Ok(match claim {
            Claim::Group(group) => {
                let (into_prefix, into) = split(group.group())?;
                let Some(into) = self.db.lookup(into.as_ref())? else {
                    return Ok(None);
                };
                self.db.conn()
                    .prepare_cached(
                        DISSOLVED_GROUP,
                    )?
                    .query_row(params![into, into_prefix, target, prefix, i64::try_from(group.n()).unwrap_or(i64::MAX)], |r| r.get(0))
                    .optional()?
            },
            Claim::Set(set) => {
                let (value_prefix, value) = split(set.value())?;
                let Some(value) = self.db.lookup(value.as_ref())? else {
                    return Ok(None);
                };
                let owner = match set.owner() {
                    Some(owner) => match self.db.lookup(owner.multihash())? {
                        Some(owner) => Some(owner),
                        None => return Ok(None),
                    },
                    None => None,
                };
                let ids: Vec<Id> = self.db.conn()
                    .prepare_cached(
                        DISSOLVED_SET,
                    )?
                    .query_map(params![value, value_prefix, i64::try_from(set.at()).unwrap_or(i64::MAX), target, prefix, set.prev().is_some(), owner], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                // The same sets replaced, too
                let mut same = None;
                for id in ids {
                    let mut prev = self.set_prev(id)?;
                    prev.sort_by_key(Link::to_bytes);
                    if prev.as_slice() == set.prev().unwrap_or_default() {
                        same = Some(id);
                        break;
                    }
                }
                same
            },
            // Never dissolved
            Claim::Sign(_) | Claim::Grant(_) | Claim::Serve(_) | Claim::Same(_) | Claim::User(_) | Claim::Rotate(_) => None,
            Claim::Lost(lost) => self.db.conn()
                .prepare_cached(
                    DISSOLVED_LOST,
                )?
                .query_row(params![target, prefix, i64::try_from(lost.at()).unwrap_or(i64::MAX)], |r| r.get(0))
                .optional()?,
            Claim::Name(named) => self.db.conn()
                .prepare_cached(
                    DISSOLVED_NAME,
                )?
                .query_row(params![target, prefix, named.name(), i64::try_from(named.n()).unwrap_or(i64::MAX)], |r| r.get(0))
                .optional()?,
            Claim::Attr(_) => self.db.conn()
                .prepare_cached(DISSOLVED_ATTR)?
                .query_row(params![target, prefix, claim.block().data()], |r| r.get(0))
                .optional()?,
            Claim::Derive(_) => self.db.conn()
                .prepare_cached(DISSOLVED_DERIVE)?
                .query_row(params![target, prefix, claim.block().data()], |r| r.get(0))
                .optional()?,
            Claim::Public(public) => self.db.conn()
                .prepare_cached(
                    DISSOLVED_PUBLIC,
                )?
                .query_row(params![target, prefix, public.mode(), i64::try_from(public.n()).unwrap_or(i64::MAX)], |r| r.get(0))
                .optional()?,
            Claim::Keep(_) | Claim::Tomb(_) | Claim::Device(_) => {
                let (n, copies) = match claim {
                    Claim::Keep(keep) => (keep.n(), keep.copies().unwrap_or_default()),
                    _ => (0, 0),
                };
                let kind = claim.kind();
                self.db.conn()
                    .prepare_cached(
                        DISSOLVED_OTHER,
                    )?
                    .query_row(params![target, prefix, kind, i64::try_from(n).unwrap_or(i64::MAX), i64::try_from(copies).unwrap_or(i64::MAX)], |r| r.get(0))
                    .optional()?
            },
        })
    }

    /// Whether a tomb targets a claim's multihash.
    fn tombstoned(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(
                "SELECT 1 FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claims c ON c.id = t.claim
                 WHERE m.multihash = ?1 AND c.kind = 'tomb' LIMIT 1",
            )?
            .exists([key.to_bytes()])?)
    }

    /// Every grant here, by CID, and the keys that signed each.
    pub fn grants(&self) -> Result<Vec<(Link, crate::claim::Grant, Vec<Link>)>> {
        let rows: Vec<(Id, Vec<u8>)> = self.db.conn()
            .prepare_cached(GRANTS)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut grants = Vec::new();
        for (id, multihash) in rows {
            let Claim::Grant(grant) = self.claim(id, "grant")? else {
                continue;
            };
            let by: Vec<Vec<u8>> = self.db.conn()
                .prepare_cached(
                    "SELECT DISTINCT b.multihash FROM claim_keys k JOIN claim_targets st ON st.target = k.key
                     JOIN sign_claims sg ON sg.id = st.claim JOIN multihashes b ON b.id = sg.by WHERE k.claim = ?1 ORDER BY b.multihash",
                )?
                .query_map([id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let by = by.iter().map(|multihash| link(&KEY_PREFIX, multihash)).collect::<Result<_>>()?;
            grants.push((link(&[0x01, 0x71], &multihash)?, grant, by));
        }
        Ok(grants)
    }

    /// The users whose root key is this key, or who've certified it as a
    /// device and not revoked it: whoever it can sign for. (`CROSS JOIN`
    /// has the few found looked up, not every multihash here read to find
    /// them.) A root's users
    /// are the key itself and whoever's first event it speaks through.
    pub fn users_of(&self, key: &Link) -> Result<Vec<Link>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(USERS_OF)?
            .query_map([key.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut users = vec![key.clone()];
        for multihash in rows {
            users.push(link(&KEY_PREFIX, &multihash)?);
        }
        Ok(users)
    }

    /// Every dissolved claim here.
    pub fn dissolved(&self) -> Result<Vec<Claim>> {
        let rows: Vec<(Id, String)> = self.db.conn()
            .prepare_cached("SELECT id, kind FROM claims WHERE claim IS NULL ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(id, kind)| self.claim(id, &kind)).collect()
    }

    /// The dissolved claim in a row, if it's one.
    pub fn dissolved_row(&self, id: Id) -> Result<Option<Claim>> {
        let kind: Option<String> = self.db.conn()
            .prepare_cached("SELECT kind FROM claims WHERE id = ?1 AND claim IS NULL")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        kind.map(|kind| self.claim(id, &kind)).transpose()
    }

    /// Whether a dissolved claim is here.
    pub fn has_dissolved(&self, claim: &Claim) -> Result<bool> {
        Ok(self.find_dissolved(claim)?.is_some())
    }

    /// Put a claim, under its multihash if it's precipitated.
    fn insert(&self, claim: &Claim, multihash: Option<Key<'_>>) -> Result<()> {
        let id = multihash.map(|key| self.db.intern(key)).transpose()?;
        let conn = self.db.conn();
        conn.prepare_cached("INSERT INTO claims (claim, kind) VALUES (?1, ?2)")?.execute(params![id, claim.kind()])?;
        let row = conn.last_insert_rowid();
        let key = match id {
            Some(id) => id,
            None => self.db.intern(claim.cid().multihash())?,
        };
        conn.prepare_cached("INSERT INTO claim_keys (claim, key) VALUES (?1, ?2)")?.execute([row, key])?;
        if let Claim::Sign(sign) = claim {
            let prev = sign.prev().map(|prev| self.db.intern(prev.multihash())).transpose()?;
            // Here again, it speaks for itself
            conn.prepare_cached("DELETE FROM sign_stubs WHERE sign = ?1")?.execute([id])?;
            conn.prepare_cached("INSERT INTO sign_claims (id, by, at, sig, prev) VALUES (?1, ?2, ?3, ?4, ?5)")?
                .execute(params![row, self.db.intern(sign.by().multihash())?, i64::try_from(sign.at()).unwrap_or(i64::MAX), sign.sig(), prev])?;
        }
        if let Claim::Set(set) = claim {
            let (value_prefix, value) = split(set.value())?;
            let owner = set.owner().map(|owner| self.db.intern(owner.multihash())).transpose()?;
            conn.prepare_cached("INSERT INTO set_claims (id, value, value_prefix, at, after, owner) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
                .execute(params![row, self.db.intern(value.as_ref())?, value_prefix, i64::try_from(set.at()).unwrap_or(i64::MAX), set.prev().is_some(), owner])?;
            let mut stmt = conn.prepare_cached("INSERT OR IGNORE INTO set_prev (claim, prev, prefix) VALUES (?1, ?2, ?3)")?;
            for prev in set.prev().unwrap_or_default() {
                let (prefix, multihash) = split(prev)?;
                stmt.execute(params![row, self.db.intern(multihash.as_ref())?, prefix])?;
            }
            let mut stmt = conn.prepare_cached("INSERT OR IGNORE INTO set_wrote (claim, path) VALUES (?1, ?2)")?;
            for path in set.written() {
                stmt.execute(params![row, path])?;
            }
        }
        if let Claim::Tomb(tomb) = claim {
            self.tomb_about(row, tomb)?;
        }
        if let Claim::Grant(_) = claim {
            conn.prepare_cached("INSERT INTO grant_claims (id, data) VALUES (?1, ?2)")?.execute(params![row, claim.block().data()])?;
        }
        if let Claim::User(_) | Claim::Rotate(_) = claim {
            conn.prepare_cached("INSERT INTO user_claims (id, data) VALUES (?1, ?2)")?.execute(params![row, claim.block().data()])?;
            self.root_event(row, claim)?;
        }
        if let Claim::Serve(serve) = claim {
            let owner = serve.owner().map(|owner| self.db.intern(owner.multihash())).transpose()?;
            conn.prepare_cached("INSERT INTO serve_claims (id, data, at, owner) VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![row, claim.block().data(), i64::try_from(serve.at()).unwrap_or(i64::MAX), owner])?;
        }
        if let Claim::Same(same) = claim {
            conn.prepare_cached("INSERT INTO same_claims (id, lens) VALUES (?1, ?2)")?.execute(params![row, same.lens()])?;
        }
        if let Claim::Name(named) = claim {
            conn.prepare_cached("INSERT INTO name_claims (id, name, n) VALUES (?1, ?2, ?3)")?
                .execute(params![row, named.name(), i64::try_from(named.n()).unwrap_or(i64::MAX)])?;
        }
        if let Claim::Public(public) = claim {
            conn.prepare_cached("INSERT INTO public_claims (id, mode, n) VALUES (?1, ?2, ?3)")?
                .execute(params![row, public.mode(), i64::try_from(public.n()).unwrap_or(i64::MAX)])?;
        }
        if let Claim::Lost(lost) = claim {
            conn.prepare_cached("INSERT INTO lost_claims (id, at) VALUES (?1, ?2)")?
                .execute(params![row, i64::try_from(lost.at()).unwrap_or(i64::MAX)])?;
        }
        if let Claim::Group(group) = claim {
            let (into_prefix, into) = split(group.group())?;
            conn.prepare_cached("INSERT INTO group_claims (id, into_, into_prefix) VALUES (?1, ?2, ?3)")?
                .execute(params![row, self.db.intern(into.as_ref())?, into_prefix])?;
            if group.n() > 0 {
                conn.prepare_cached("INSERT INTO group_n (claim, n) VALUES (?1, ?2)")?
                    .execute(params![row, i64::try_from(group.n()).unwrap_or(i64::MAX)])?;
            }
        }
        if let Claim::Attr(attr) = claim {
            conn.prepare_cached("INSERT INTO attr_claims (id, name, text, data) VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![row, attr.name(), attr.value().map(ToString::to_string), claim.block().data()])?;
        }
        if let Claim::Derive(derive) = claim {
            conn.prepare_cached("INSERT INTO derive_claims (id, data) VALUES (?1, ?2)")?.execute(params![row, claim.block().data()])?;
            for source in derive.from() {
                conn.prepare_cached("INSERT OR IGNORE INTO derive_from (source, claim) VALUES (?1, ?2)")?.execute([self.db.intern(source.multihash())?, row])?;
            }
        }
        let mut stmt = conn.prepare_cached("INSERT OR IGNORE INTO claim_targets (claim, target, prefix) VALUES (?1, ?2, ?3)")?;
        for target in claim.target() {
            let (prefix, multihash) = split(target)?;
            stmt.execute(params![row, self.db.intern(multihash.as_ref())?, prefix])?;
        }
        if let Claim::Keep(keep) = claim {
            self.insert_keep(row, keep)?;
        }
        Ok(())
    }

    /// What a keep says besides its targets, in its row's tables.
    fn insert_keep(&self, row: Id, keep: &Keep) -> Result<()> {
        let conn = self.db.conn();
        if keep.n() > 0 {
            conn.prepare_cached("INSERT INTO keep_n (claim, n) VALUES (?1, ?2)")?
                .execute(params![row, i64::try_from(keep.n()).unwrap_or(i64::MAX)])?;
        }
        if let Some(copies) = keep.copies() {
            conn.prepare_cached("INSERT INTO keep_copies (claim, copies) VALUES (?1, ?2)")?
                .execute(params![row, i64::try_from(copies).unwrap_or(i64::MAX)])?;
        }
        for device in keep.pinned_on() {
            let (prefix, multihash) = split(device)?;
            conn.prepare_cached("INSERT OR IGNORE INTO keep_on (claim, device, prefix) VALUES (?1, ?2, ?3)")?
                .execute(params![row, self.db.intern(multihash.as_ref())?, prefix])?;
        }
        Ok(())
    }

    /// The latest a lost claim that counts says a block couldn't be found,
    /// whether or not it's been found since.
    pub fn lost(&self, target: Key<'_>) -> Result<Option<u64>> {
        let at: Option<i64> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT max(l.at) FROM multihashes m JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim JOIN lost_claims l ON l.id = c.id
                 WHERE m.multihash = ?1 AND c.kind = 'lost' AND {LIVE}"
            ))?
            .query_row([target.to_bytes()], |row| row.get(0))?;
        Ok(at.map(|at| u64::try_from(at).unwrap_or_default()))
    }

    /// Who serves an anchor, as the latest serve claim that counts in the
    /// view looked at says, as a set of it would count.
    pub fn serving(&self, anchor: Key<'_>) -> Result<Option<crate::claim::Serve>> {
        Ok(self.serves(anchor)?.into_iter().next().map(|(_, serve)| serve))
    }

    /// Every anchor a node serves, as the serve claims that count in the
    /// view looked at say, and how.
    pub fn served_by(&self, node: &[u8]) -> Result<Vec<(Link, crate::claim::Serve)>> {
        let anchors: Vec<(Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached(SERVED)?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut served = Vec::new();
        for (prefix, multihash) in anchors {
            let anchor = link(&prefix, &multihash)?;
            if let Some(serve) = self.serving(anchor.multihash())?.filter(|serve| serve.node() == node) {
                served.push((anchor, serve));
            }
        }
        Ok(served)
    }

    /// The serve claims that count of an anchor, in the view looked at, by
    /// their CIDs, latest first: what's withdrawn by a tomb.
    pub fn serves(&self, anchor: Key<'_>) -> Result<Vec<(Link, crate::claim::Serve)>> {
        self.viewing(anchor, |anchor| self.serves_here(anchor))
    }

    fn serves_here(&self, anchor: Key<'_>) -> Result<Vec<(Link, crate::claim::Serve)>> {
        let anchor = super::owned(anchor)?.to_bytes();
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT s.data FROM claim_targets t JOIN multihashes m ON m.id = t.target
                 JOIN claims c ON c.id = t.claim JOIN serve_claims s ON s.id = c.id
                 WHERE m.multihash = ?1 AND c.kind = 'serve' AND {here}
                 ORDER BY s.at DESC, c.id DESC",
                here = here("c", "s", "t"),
            ))?
            .query_map([anchor], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|data| match Claim::parse(&data) {
                Some(claim @ Claim::Serve(_)) => {
                    let cid = claim.cid();
                    let Claim::Serve(serve) = claim else { return None };
                    Some((cid, serve))
                },
                _ => None,
            })
            .collect())
    }

    /// The lenses that same claims that count of a block read it through,
    /// by its CID, as it's named in them: none for each codec's data model.
    pub fn same_lenses(&self, target: &Link) -> Result<Vec<Option<String>>> {
        let (prefix, multihash) = split(target)?;
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT s.lens FROM multihashes m JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim JOIN same_claims s ON s.id = c.id
                 WHERE m.multihash = ?1 AND t.prefix = ?2 AND c.kind = 'same' AND {LIVE}
                 ORDER BY s.lens"
            ))?
            .query_map(params![multihash.to_bytes(), prefix], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// What same claims that count say a block is the same as, read through
    /// `lens`, by CID: all that's the same as it, or as what is, and so on,
    /// but itself.
    pub fn same_as(&self, target: &Link, lens: Option<&str>) -> Result<Vec<Link>> {
        let (prefix, multihash) = split(target)?;
        // By CID, not multihash: one multihash is different things to
        // different codecs
        let rows = self.db.conn()
            .prepare_cached(&same_as_sql())?
            .query_map(params![multihash.to_bytes(), prefix, lens], pair)?
            .collect::<Vec<_>>();
        Ok(links(rows.into_iter())?.into_iter().filter(|link| link != target).collect())
    }

    /// The same claims that count which say, through `lens`, that `a` and
    /// `b` are the same, by their CIDs: what's taken back by a tomb.
    pub fn saying_same(&self, a: &Link, b: &Link, lens: Option<&str>) -> Result<Vec<Link>> {
        let ((a_prefix, a), (b_prefix, b)) = (split(a)?, split(b)?);
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT k.multihash FROM claims c JOIN same_claims s ON s.id = c.id
                 JOIN claim_targets ta ON ta.claim = c.id JOIN multihashes ma ON ma.id = ta.target
                 JOIN claim_targets tb ON tb.claim = c.id JOIN multihashes mb ON mb.id = tb.target
                 JOIN multihashes k ON k.id = c.claim
                 WHERE ma.multihash = ?1 AND ta.prefix = ?2 AND mb.multihash = ?3 AND tb.prefix = ?4
                     AND c.kind = 'same' AND s.lens IS ?5 AND {LIVE}"
            ))?
            .query_map(params![a.to_bytes(), a_prefix, b.to_bytes(), b_prefix, lens], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|multihash| claim_link(multihash)).collect()
    }

    /// The same claims that count which name `target` itself, read through
    /// `lens`, by their CIDs, at most `limit` of them.
    pub fn saying_same_of(&self, target: &Link, lens: Option<&str>, limit: usize) -> Result<Vec<Link>> {
        let (prefix, multihash) = split(target)?;
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT k.multihash FROM multihashes m JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim JOIN same_claims s ON s.id = c.id
                 JOIN multihashes k ON k.id = c.claim
                 WHERE m.multihash = ?1 AND t.prefix = ?2 AND c.kind = 'same' AND s.lens IS ?3 AND {LIVE}
                 ORDER BY c.id LIMIT ?4"
            ))?
            .query_map(params![multihash.to_bytes(), prefix, lens, i64::try_from(limit).unwrap_or(i64::MAX)], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|multihash| claim_link(multihash)).collect()
    }

    /// Walk a public unit's reach, keeping it: from what it names, or
    /// from a block of it that's arrived, whose links it's now known by.
    /// What it links to is followed, short of what's in its reach already
    /// and of other units, anchors and groups, which are kept as its edges
    /// and returned. Links are as the catalog's stores index them, a mount
    /// point's to the anchor it mounts among them, whose tables are in any
    /// catalog's database.
    fn walk_public(&self, unit: Id, from: Option<Id>) -> Result<Vec<Id>> {
        // Anchors and groups, which are units of their own
        const BOUNDARY: &str = "(EXISTS (SELECT 1 FROM claim_targets bt JOIN claims bc ON bc.id = bt.claim WHERE bt.target = down.id AND bc.kind = 'set')
             OR EXISTS (SELECT 1 FROM group_claims bg WHERE bg.into_ = down.id))";
        const UNMARKED: &str = "NOT EXISTS (SELECT 1 FROM public_reach p WHERE p.block = l.target AND p.unit = ?1)";
        // An anchor's what it is now, every head of it if it's forked, by
        // whichever account's sets count here; a group, its members
        let start = if from.is_some() {
            "SELECT ?2, 1".to_owned()
        }
        else {
            format!(
                "SELECT ?1, 1
                 UNION SELECT value, 1 FROM anchor_values_any WHERE anchor = ?1
                 UNION SELECT t.target, 1 FROM group_claims g JOIN claims c ON c.id = g.id JOIN claim_targets t ON t.claim = c.id
                     WHERE g.into_ = ?1 AND {LIVE_ANY}"
            )
        };
        let sql = format!(
            "WITH RECURSIVE down (id, start) AS (
                 {start}
                 UNION SELECT l.target, 0 FROM unixfs_links l JOIN down ON l.node = down.id WHERE (down.start OR NOT {BOUNDARY}) AND {UNMARKED}
                 UNION SELECT l.target, 0 FROM ipld_links l JOIN down ON l.block = down.id WHERE (down.start OR NOT {BOUNDARY}) AND {UNMARKED}
                 UNION SELECT l.target, 0 FROM refs l JOIN down ON l.source = down.id WHERE (down.start OR NOT {BOUNDARY}) AND {UNMARKED}
             )
             SELECT id, max(NOT start AND {BOUNDARY}) FROM down GROUP BY id"
        );
        let conn = self.db.conn();
        let mut stmt = conn.prepare_cached(&sql)?;
        let row = |row: &rusqlite::Row<'_>| Ok((row.get::<_, Id>(0)?, row.get::<_, bool>(1)?));
        let reached: Vec<(Id, bool)> = match from {
            Some(from) => stmt.query_map(params![unit, from], row)?.collect::<rusqlite::Result<_>>()?,
            None => stmt.query_map([unit], row)?.collect::<rusqlite::Result<_>>()?,
        };
        let mut reach = conn.prepare_cached("INSERT OR IGNORE INTO public_reach (block, unit) VALUES (?1, ?2)")?;
        let mut edge = conn.prepare_cached("INSERT OR IGNORE INTO public_edges (unit, child) VALUES (?1, ?2)")?;
        let mut children = Vec::new();
        for (block, boundary) in reached {
            reach.execute([block, unit])?;
            if boundary && block != unit {
                edge.execute([unit, block])?;
                children.push(block);
            }
        }
        Ok(children)
    }

    /// Build a public unit's reach afresh, and those of the units it
    /// reaches which aren't yet.
    fn build_public(&self, unit: Id) -> Result<()> {
        let conn = self.db.conn();
        conn.prepare_cached("INSERT OR IGNORE INTO public_units (unit) VALUES (?1)")?.execute([unit])?;
        let mut pending = vec![unit];
        while let Some(unit) = pending.pop() {
            conn.prepare_cached("DELETE FROM public_edges WHERE unit = ?1")?.execute([unit])?;
            conn.prepare_cached("DELETE FROM public_reach WHERE unit = ?1")?.execute([unit])?;
            for child in self.walk_public(unit, None)? {
                if self.new_public_unit(child)? {
                    pending.push(child);
                }
            }
        }
        Ok(())
    }

    /// Note a unit, saying whether it's new, so yet to be built.
    fn new_public_unit(&self, unit: Id) -> Result<bool> {
        Ok(self.db.conn().prepare_cached("INSERT OR IGNORE INTO public_units (unit) VALUES (?1)")?.execute([unit])? > 0)
    }

    /// A block's arrived: what it links to is in the reach of each unit
    /// it's in, but those it's an edge of, the unit it is being its own,
    /// and of each holder it's in.
    pub(super) fn arrived(&self, block: Id) -> Result<()> {
        self.kept_arrived(block)?;
        let units: Vec<Id> = self.db.conn()
            .prepare_cached(
                "SELECT r.unit FROM public_reach r WHERE r.block = ?1
                 AND NOT EXISTS (SELECT 1 FROM public_edges e WHERE e.unit = r.unit AND e.child = ?1)",
            )?
            .query_map([block], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for unit in units {
            for child in self.walk_public(unit, Some(block))? {
                if self.new_public_unit(child)? {
                    self.build_public(child)?;
                }
            }
        }
        Ok(())
    }

    /// Build every public unit afresh, from what public claims name,
    /// counting or not, since a claim may count later: when who's
    /// authorized changes, which changes which sets count, and once, for
    /// repos made before units.
    pub(super) fn rebuild_public(&self) -> Result<()> {
        self.db.conn().execute_batch("DELETE FROM public_edges; DELETE FROM public_reach; DELETE FROM public_units;")?;
        let targets: Vec<Id> = self.db.conn()
            .prepare_cached("SELECT DISTINCT t.target FROM claims c JOIN claim_targets t ON t.claim = c.id WHERE c.kind = 'public'")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for target in targets {
            if self.new_public_unit(target)? {
                self.build_public(target)?;
            }
        }
        Ok(())
    }

    /// Keep what's public up with a claim just put: a public claim's
    /// targets are units; a set changes an anchor, a group a group, and a
    /// tomb or signature of one may, so their units are built afresh, or,
    /// if they aren't units yet, those whose reach they're in, which then
    /// find them so. Who's authorized changing, everything is.
    fn public_changed(&self, claim: &Claim, authorizing: bool) -> Result<()> {
        if let Claim::Public(public) = claim {
            for target in public.target() {
                let target = self.db.intern(target.multihash())?;
                if self.new_public_unit(target)? {
                    self.build_public(target)?;
                }
            }
            return Ok(());
        }
        if !self.db.conn().prepare_cached("SELECT 1 FROM public_units LIMIT 1")?.exists([])? {
            return Ok(());
        }
        if authorizing {
            return self.rebuild_public();
        }
        let mut changed = Vec::new();
        match claim {
            Claim::Set(_) | Claim::Group(_) => changed.extend(self.public_moved(claim)?),
            Claim::Tomb(_) | Claim::Sign(_) => {
                for target in claim.target() {
                    match crate::claim::dissolved(target) {
                        Some(dissolved) => changed.extend(self.public_moved(&dissolved)?),
                        None => changed.extend(
                            self.db.conn()
                                .prepare_cached(
                                    "SELECT t.target FROM multihashes m JOIN claims c ON c.claim = m.id JOIN claim_targets t ON t.claim = c.id
                                     WHERE m.multihash = ?1 AND c.kind = 'set'
                                     UNION SELECT g.into_ FROM multihashes m JOIN claims c ON c.claim = m.id JOIN group_claims g ON g.id = c.id
                                     WHERE m.multihash = ?1",
                                )?
                                .query_map([target.multihash().to_bytes()], |row| row.get::<_, Id>(0))?
                                .collect::<rusqlite::Result<Vec<_>>>()?,
                        ),
                    }
                }
            },
            _ => {},
        }
        changed.sort_unstable();
        changed.dedup();
        for moved in changed {
            let is_unit = self.db.conn().prepare_cached("SELECT 1 FROM public_units WHERE unit = ?1")?.exists([moved])?;
            let units: Vec<Id> = if is_unit {
                vec![moved]
            }
            else {
                self.db.conn()
                    .prepare_cached("SELECT DISTINCT unit FROM public_reach WHERE block = ?1")?
                    .query_map([moved], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for unit in units {
                self.build_public(unit)?;
            }
        }
        Ok(())
    }

    /// What a set or group changes, if it's here: the anchors it sets, or
    /// the group it's of.
    fn public_moved(&self, claim: &Claim) -> Result<Vec<Id>> {
        let moved: Vec<&Link> = match claim {
            Claim::Set(set) => set.target().iter().collect(),
            Claim::Group(group) => vec![group.group()],
            _ => Vec::new(),
        };
        moved.into_iter().filter_map(|link| self.db.lookup(link.multihash()).transpose()).collect()
    }

    /// Whether a public claim that counts for anyone here, of a mode this
    /// knows, reaches a block: names a unit whose reach it's in, or one
    /// whose reach that's an edge of, and so on.
    pub fn is_public(&self, key: Key<'_>) -> Result<bool> {
        Ok(self.db.conn().prepare_cached(&is_public_sql())?.exists([key.to_bytes()])?)
    }

    /// What public claims that count make public, as (mode, target), by
    /// target: the roots, of whatever mode, known or not.
    pub fn public_roots(&self) -> Result<Vec<(String, Link)>> {
        let rows: Vec<(String, Vec<u8>, Vec<u8>)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT p.mode, t.prefix, m.multihash FROM claims c JOIN public_claims p ON p.id = c.id
                 JOIN claim_targets t ON t.claim = c.id JOIN multihashes m ON m.id = t.target
                 WHERE c.kind = 'public' AND {LIVE}
                 ORDER BY m.multihash, p.mode"
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(mode, prefix, multihash)| Ok((mode, link(&prefix, &multihash)?))).collect()
    }

    /// The public claims that count which name a block, by their CIDs:
    /// what's taken back by a tomb.
    pub fn publishing(&self, target: Key<'_>) -> Result<Vec<Link>> {
        let ids: Vec<Id> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT c.id FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claims c ON c.id = t.claim
                 WHERE m.multihash = ?1 AND c.kind = 'public' AND {LIVE}"
            ))?
            .query_map([target.to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.into_iter().map(|id| Ok(self.claim(id, "public")?.cid())).collect()
    }

    /// What each device is called, by the names that count: of those naming
    /// it, the one with the greatest `n`, and of those, the least CID, so
    /// every node says the same of names given at once.
    pub fn names(&self) -> Result<Vec<(Link, String)>> {
        // Each name's device key, name, `n`, claim multihash and row
        type Named = (Vec<u8>, String, i64, Option<Vec<u8>>, Id);
        let rows: Vec<Named> = self.db.conn()
            .prepare_cached(&names_sql())?
            .query_map([KEY_PREFIX.as_slice()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut best: std::collections::BTreeMap<Vec<u8>, (i64, Vec<u8>, String)> = std::collections::BTreeMap::new();
        for (key, name, n, claim, id) in rows {
            // A dissolved claim's CID is its own bytes
            let cid = match claim {
                Some(claim) => claim,
                None => self.claim(id, "name")?.cid().to_bytes(),
            };
            let better = best.get(&key).is_none_or(|(most, least, _)| n > *most || (n == *most && cid < *least));
            if better {
                best.insert(key, (n, cid, name));
            }
        }
        best.into_iter().map(|(key, (_, _, name))| Ok((link(&KEY_PREFIX, &key)?, name))).collect()
    }

    /// The name claims that count naming a device, by their CIDs, what a
    /// tomb takes back; and the greatest `n` of any naming it, counting or
    /// not, so the next is greater.
    pub fn naming(&self, key: &Link) -> Result<(Vec<Link>, Option<u64>)> {
        let multihash = key.multihash().to_bytes();
        let ids: Vec<Id> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT c.id FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claims c ON c.id = t.claim
                 WHERE m.multihash = ?1 AND c.kind = 'name' AND {LIVE}"
            ))?
            .query_map([&multihash], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let most: Option<i64> = self.db.conn()
            .prepare_cached(
                "SELECT max(n.n) FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN name_claims n ON n.id = t.claim
                 WHERE m.multihash = ?1",
            )?
            .query_row([&multihash], |row| row.get(0))?;
        let naming = ids.into_iter().map(|id| Ok(self.claim(id, "name")?.cid())).collect::<Result<_>>()?;
        Ok((naming, most.map(|most| u64::try_from(most).unwrap_or_default())))
    }

    /// A device's certificates that count, by their CIDs: what a name of it
    /// targets besides its key, so it reaches whoever holds them.
    pub fn certificates(&self, key: &Link) -> Result<Vec<Link>> {
        let ids: Vec<Id> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT c.id FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claims c ON c.id = t.claim
                 WHERE m.multihash = ?1 AND c.kind = 'device' AND {LIVE_ANY}"
            ))?
            .query_map([key.multihash().to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.into_iter().map(|id| Ok(self.claim(id, "device")?.cid())).collect()
    }

    /// What lost claims that count say, as (block, when), the latest of each.
    pub fn all_lost(&self) -> Result<Vec<(Link, u64)>> {
        let rows: Vec<(Vec<u8>, Vec<u8>, i64)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT t.prefix, m.multihash, max(l.at) FROM claims c
                 JOIN lost_claims l ON l.id = c.id
                 JOIN claim_targets t ON t.claim = c.id JOIN multihashes m ON m.id = t.target
                 WHERE c.kind = 'lost' AND {LIVE}
                 GROUP BY t.target ORDER BY m.multihash"
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(prefix, multihash, at)| Ok((link(&prefix, &multihash)?, u64::try_from(at).unwrap_or_default()))).collect()
    }

    /// Up to `limit` blocks lost claims put after the row `cursor` are about,
    /// counting or not, and the row to go on from.
    pub fn lost_since(&self, cursor: i64, limit: usize) -> Result<(Vec<Multihash>, i64)> {
        let rows: Vec<(i64, Vec<u8>)> = self.db.conn()
            .prepare_cached(&lost_since_sql())?
            .query_map(params![cursor, i64::try_from(limit).unwrap_or(i64::MAX)], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let latest = rows.last().map_or(cursor, |(id, _)| *id);
        let keys = rows.iter().map(|(_, key)| decode_key(NAME, key)).collect::<Result<_>>()?;
        Ok((keys, latest))
    }

    /// The lost claims that count of a block, by their CIDs.
    pub fn losing(&self, target: Key<'_>) -> Result<Vec<Link>> {
        let rows: Vec<(Id, String)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT c.id, c.kind FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claims c ON c.id = t.claim
                 WHERE m.multihash = ?1 AND c.kind = 'lost' AND {LIVE}"
            ))?
            .query_map([target.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(id, kind)| Ok(self.claim(id, &kind)?.cid())).collect()
    }

    /// Whether a keep that counts targets a block, under any CID.
    pub fn kept(&self, target: Key<'_>) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "SELECT 1 FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claims c ON c.id = t.claim
                 WHERE m.multihash = ?1 AND c.kind = 'keep' AND {LIVE}"
            ))?
            .exists([target.to_bytes()])?)
    }

    /// Every block a keep that counts targets, under the CIDs it was kept
    /// by.
    pub fn keeps(&self) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(&keeps_sql())?;
        links(stmt.query_map([], pair)?)
    }

    /// The keeps that count of a block, as CIDs.
    pub fn keeping(&self, target: Key<'_>) -> Result<Vec<Link>> {
        let rows: Vec<(Id, Option<Vec<u8>>)> = self.db.conn()
            .prepare_cached(&format!(
                "SELECT DISTINCT c.id, k.multihash FROM multihashes m
                 JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim
                 LEFT JOIN multihashes k ON k.id = c.claim
                 WHERE m.multihash = ?1 AND c.kind = 'keep' AND {LIVE}"
            ))?
            .query_map([target.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|(id, multihash)| match multihash {
                Some(multihash) => Ok(crate::cid::AnyCid::V1(Cidv1::new(DAG_CBOR_CODEC, super::decode_key(NAME, &multihash)?))),
                None => Ok(self.claim(id, "keep")?.cid()),
            })
            .collect()
    }

    /// Whether a block's been let go of on purpose: it's had keeps, and a
    /// tomb that counts retracts every one, counting or not. A keep that
    /// only stopped counting, its signer revoked, doesn't retire it.
    pub fn retired(&self, target: Key<'_>) -> Result<bool> {
        let keeps: Vec<Id> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT c.id FROM multihashes m JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim WHERE m.multihash = ?1 AND c.kind = 'keep'",
            )?
            .query_map([target.to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut tombed = self.db.conn().prepare_cached(&format!(
            "SELECT 1 FROM claim_keys kk JOIN claim_targets tt ON tt.target = kk.key
             JOIN claims c ON c.id = tt.claim AND c.kind = 'tomb' WHERE kk.claim = ?1 AND {LIVE} LIMIT 1"
        ))?;
        for keep in &keeps {
            if !tombed.exists([keep])? {
                return Ok(false);
            }
        }
        Ok(!keeps.is_empty())
    }

    /// Every keep of a block, counting or not, by CID.
    pub fn keeps_of(&self, target: Key<'_>) -> Result<Vec<Link>> {
        let rows: Vec<(Id, Option<Vec<u8>>)> = self.db.conn()
            .prepare_cached(
                "SELECT DISTINCT c.id, k.multihash FROM multihashes m JOIN claim_targets t ON t.target = m.id
                 JOIN claims c ON c.id = t.claim LEFT JOIN multihashes k ON k.id = c.claim
                 WHERE m.multihash = ?1 AND c.kind = 'keep'",
            )?
            .query_map([target.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|(id, multihash)| match multihash {
                Some(multihash) => Ok(crate::cid::AnyCid::V1(Cidv1::new(DAG_CBOR_CODEC, super::decode_key(NAME, &multihash)?))),
                None => Ok(self.claim(id, "keep")?.cid()),
            })
            .collect()
    }

    /// Every tag on a block that counts, under any CID.
    pub fn tags(&self, target: Key<'_>) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "SELECT DISTINCT g.into_prefix, i.multihash FROM multihashes m
             JOIN claim_targets t ON t.target = m.id
             JOIN claims c ON c.id = t.claim
             JOIN group_claims g ON g.id = c.id
             JOIN multihashes i ON i.id = g.into_
             WHERE m.multihash = ?1 AND {LIVE}
             ORDER BY i.multihash"
        ))?;
        links(stmt.query_map([target.to_bytes()], pair)?)
    }

    /// Every tag that counts on anything.
    pub fn all_tags(&self) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "SELECT DISTINCT g.into_prefix, i.multihash FROM claims c
             JOIN group_claims g ON g.id = c.id
             JOIN multihashes i ON i.id = g.into_
             WHERE {LIVE}
             ORDER BY i.multihash"
        ))?;
        links(stmt.query_map([], pair)?)
    }

    /// When this node first knew of a block, as an order: the id it's
    /// interned by, which grows as blocks are first stored or named. None
    /// if it never has been.
    pub fn known_since(&self, key: Key<'_>) -> Result<Option<Id>> {
        let mut stmt = self.db.conn().prepare_cached("SELECT id FROM multihashes WHERE multihash = ?1")?;
        Ok(stmt.query_row([key.to_bytes()], |row| row.get(0)).optional()?)
    }

    /// Every block with a tag that counts, under the CIDs it was tagged by.
    pub fn tagged(&self, tag: Key<'_>) -> Result<Vec<Link>> {
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "SELECT DISTINCT t.prefix, m.multihash FROM multihashes i
             JOIN group_claims g ON g.into_ = i.id
             JOIN claims c ON c.id = g.id
             JOIN claim_targets t ON t.claim = c.id
             JOIN multihashes m ON m.id = t.target
             WHERE i.multihash = ?1 AND {LIVE}
             ORDER BY m.multihash, t.prefix"
        ))?;
        links(stmt.query_map([tag.to_bytes()], pair)?)
    }

    /// The claims that count which tag a block with a tag, as CIDs and
    /// what they say.
    pub fn tagging(&self, target: Key<'_>, tag: Key<'_>) -> Result<Vec<(Link, Group)>> {
        let mut stmt = self.db.conn().prepare_cached(&format!(
            "SELECT DISTINCT c.id, k.multihash FROM multihashes m
             JOIN claim_targets t ON t.target = m.id
             JOIN claims c ON c.id = t.claim
             JOIN group_claims g ON g.id = c.id
             JOIN multihashes i ON i.id = g.into_
             LEFT JOIN multihashes k ON k.id = c.claim
             WHERE m.multihash = ?1 AND i.multihash = ?2 AND {LIVE}"
        ))?;
        let rows = stmt.query_map([target.to_bytes(), tag.to_bytes()], |row| Ok((row.get::<_, Id>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)))?;
        rows.map(|row| {
            let (id, multihash) = row?;
            let group = self.group(id)?;
            let cid = match multihash {
                Some(multihash) => crate::cid::AnyCid::V1(Cidv1::new(DAG_CBOR_CODEC, super::decode_key(NAME, &multihash)?)),
                None => Claim::Group(group.clone()).cid(),
            };
            Ok((cid, group))
        })
        .collect()
    }
}

/// Let a claims table made before some kinds of claim hold them: its CHECK
/// constraint, which doesn't touch how rows are stored, is rewritten in
/// place, as `SQLite` documents for such changes.
fn widen_kinds(db: &Db) -> Result<()> {
    const KINDS: &str = "CHECK (kind IN ('group', 'keep', 'set', 'tomb', 'sign', 'device', 'lost', 'grant', 'serve', 'same', 'public', 'name', 'next', 'user', 'rotate', 'attr', 'derive'))";
    let conn = db.conn();
    let sql: String = conn.query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'claims'", [], |row| row.get(0))?;
    if sql.contains(KINDS) {
        return Ok(());
    }
    let Some(start) = sql.find("CHECK (kind IN (") else {
        return Ok(());
    };
    let Some(len) = sql.get(start..).and_then(|rest| rest.find("))")) else {
        return Ok(());
    };
    let Some(old) = sql.get(start..start.saturating_add(len).saturating_add(2)) else {
        return Ok(());
    };
    let version: i64 = conn.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA writable_schema = ON")?;
    let widened = conn.execute(
        "UPDATE sqlite_schema SET sql = replace(sql, ?1, ?2) WHERE type = 'table' AND name = 'claims'",
        params![old, KINDS],
    );
    let bumped = conn.execute_batch(&format!("PRAGMA schema_version = {}", version.saturating_add(1)));
    conn.execute_batch("PRAGMA writable_schema = OFF")?;
    widened?;
    bumped?;
    Ok(())
}

/// The multihash a claim row is known by: its own if precipitated, its
/// identity if dissolved.
fn key_of(claim: Option<Vec<u8>>, dissolved: impl FnOnce() -> Result<Claim>) -> Result<Multihash> {
    if let Some(bytes) = claim {
        return super::decode_key(NAME, &bytes);
    }
    Ok(Multihash::from(dissolved()?.block().cid().clone()))
}

impl Store for ClaimStore {
    fn name(&self) -> &'static str { NAME }
    fn refs(&self) -> Option<&dyn RefIndex> { Some(self) }

    /// A claim goes with its rows, and whatever it said of who's
    /// authorized or what's public is worked out again. A sign leaves its
    /// place in its key's chain (`sign_stubs`): without it, revoking the
    /// key would trust nothing signed before the one gone.
    fn remove(&self, key: Key<'_>) -> Result<Option<u64>> {
        let Some((id, kind)) = self.row_of(key)? else {
            return Ok(Some(0));
        };
        let claim = self.claim(id, &kind)?;
        let bytes = crate::dag::len64(claim.block().data());
        self.db.atomically(|| {
            let authorizing = self.changes_who_is_authorized(&claim)?;
            self.db.conn()
                .prepare_cached("INSERT OR REPLACE INTO sign_stubs (sign, id, by, at, prev) SELECT c.claim, c.id, s.by, s.at, s.prev FROM sign_claims s JOIN claims c ON c.id = s.id WHERE s.id = ?1")?
                .execute([id])?;
            self.db.conn().prepare_cached("DELETE FROM claims WHERE id = ?1")?.execute([id])?;
            let reauthorized = authorizing && self.reauthorize()?;
            self.public_changed(&claim, authorizing)?;
            self.kept_changed(&claim, reauthorized, true)?;
            Ok(Some(bytes))
        })
    }
}

impl ClaimStore {
    /// A claim's row and kind, by the multihash it's known by: its own,
    /// or a dissolved one's identity.
    pub fn row_of(&self, key: Key<'_>) -> Result<Option<(Id, String)>> {
        Ok(self.db.conn()
            .prepare_cached("SELECT c.id, c.kind FROM multihashes m JOIN claim_keys k ON k.key = m.id JOIN claims c ON c.id = k.claim WHERE m.multihash = ?1")?
            .query_row([key.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?)
    }

    /// Whether a claim's retracted: a tomb that counts targets it, and it
    /// counts for no one. A tomb whose signer isn't known to be authorized
    /// yet, its certificate still to come, retracts nothing.
    pub fn retracted_row(&self, id: Id) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "SELECT EXISTS (SELECT 1 FROM claim_keys tk JOIN claim_targets x ON x.target = tk.key JOIN claims c ON c.id = x.claim
                     WHERE tk.claim = ?1 AND c.kind = 'tomb' AND {LIVE_ANY})
                     AND NOT {LIVE_ANY}
                 FROM claims c WHERE c.id = ?1"
            ))?
            .query_row([id], |row| row.get(0))
            .optional()?
            .unwrap_or(false))
    }

    /// What a claim's about: its targets, by multihash.
    pub fn about(&self, id: Id) -> Result<Vec<Multihash>> {
        self.targets(id)?.iter().map(|target| super::owned(target.multihash())).collect()
    }

    /// The claims that stand about a block, by the multihashes they're known
    /// by, in order: those targeting it, and sets of anchors to it, that
    /// count for the acting user. Members holding it should have the same,
    /// so what's on its way out is left out: what's retracted, and reports
    /// of its being lost.
    pub fn standing(&self, key: Key<'_>) -> Result<Vec<Vec<u8>>> {
        Ok(self.db.conn()
            .prepare_cached(&format!(
                "SELECT m.multihash FROM (
                     SELECT t.claim AS id FROM multihashes b JOIN claim_targets t ON t.target = b.id WHERE b.multihash = ?1
                     UNION SELECT s.id FROM multihashes b JOIN set_claims s ON s.value = b.id WHERE b.multihash = ?1
                 ) x CROSS JOIN claims c ON c.id = x.id JOIN claim_keys k ON k.claim = c.id JOIN multihashes m ON m.id = k.key
                 WHERE c.kind NOT IN ('sign', 'tomb', 'lost') AND {LIVE} ORDER BY m.multihash"
            ))?
            .query_map([key.to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Whether any of what a claim's about is a claim here.
    pub fn about_a_claim_here(&self, id: Id) -> Result<bool> {
        Ok(self.db.conn()
            .prepare_cached("SELECT 1 FROM claim_targets t CROSS JOIN claim_keys k ON k.key = t.target WHERE t.claim = ?1 LIMIT 1")?
            .exists([id])?)
    }

    /// The claims about a block, anchor or claim, by the multihashes
    /// they're known by: those targeting it.
    pub fn about_this(&self, key: Key<'_>) -> Result<Vec<Multihash>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(
                "SELECT km.multihash FROM multihashes m JOIN claim_targets t ON t.target = m.id JOIN claim_keys k ON k.claim = t.claim
                 JOIN multihashes km ON km.id = k.key WHERE m.multihash = ?1",
            )?
            .query_map([key.to_bytes()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|bytes| decode_key(NAME, bytes)).collect()
    }

    /// Up to `k` claims, by the multihashes they're known by, from a place
    /// in the table picked at random; all of them if `k` is None.
    pub fn sample_keys(&self, k: Option<usize>) -> Result<Vec<Multihash>> {
        let conn = self.db.conn();
        let rows: Vec<Vec<u8>> = match k {
            None => conn.prepare_cached("SELECT m.multihash FROM claim_keys k JOIN multihashes m ON m.id = k.key")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            Some(k) => {
                let k = i64::try_from(k).unwrap_or(i64::MAX);
                let start: i64 = conn.prepare_cached("SELECT abs(random()) % (coalesce(max(claim), 0) + 1) FROM claim_keys")?.query_row([], |row| row.get(0))?;
                let mut from = conn.prepare_cached(
                    "SELECT m.multihash FROM claim_keys k JOIN multihashes m ON m.id = k.key WHERE k.claim >= ?1 ORDER BY k.claim LIMIT ?2",
                )?;
                let mut rows: Vec<Vec<u8>> = from.query_map([start, k], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
                // Round from the start, for what's short
                let short = k.saturating_sub(i64::try_from(rows.len()).unwrap_or(i64::MAX));
                if short > 0 && start > 0 {
                    let mut wrap = conn.prepare_cached(
                        "SELECT m.multihash FROM claim_keys k JOIN multihashes m ON m.id = k.key WHERE k.claim < ?1 ORDER BY k.claim LIMIT ?2",
                    )?;
                    rows.extend(wrap.query_map([start, short], |row| row.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?);
                }
                rows
            },
        };
        rows.iter().map(|bytes| decode_key(NAME, bytes)).collect()
    }
}

impl BlockIndex for ClaimStore {
    /// Precipitated claims; dissolved ones aren't blocks, but their CIDs.
    /// Found by its row, not rebuilt: a tag given to a thousand files is
    /// a thousand rows to put back together.
    fn has(&self, key: Key<'_>) -> Result<bool> {
        let Some(id) = self.db.lookup(key)? else {
            return Ok(false);
        };
        Ok(self.db.conn().prepare_cached("SELECT 1 FROM claims WHERE claim = ?1")?.exists([id])?)
    }

    fn keys(&self) -> Result<Vec<Multihash>> {
        query_keys(
            &self.db,
            NAME,
            "SELECT m.multihash FROM multihashes m WHERE m.id IN (SELECT claim FROM claims)",
        )
    }
}

impl BlockSource for ClaimStore {
    fn get(&self, key: Key<'_>) -> Result<Option<Vec<u8>>> {
        Ok(self.load(key)?.map(|claim| claim.block().into_data().into_vec()))
    }
}

impl BlockStore for ClaimStore {
    fn put(&self, block: &Block) -> Result<Put> {
        if block.cid().codec() != DAG_CBOR_CODEC {
            return Ok(Put::Declined);
        }
        let Some(claim) = Claim::parse(block.data()) else {
            return Ok(Put::Declined);
        };
        let key = block.cid().multihash();
        let dissolved = block.cid().hashcode() == IDENTITY;
        // An identity CID for a claim that should be hashed isn't one
        if dissolved && !claim.dissolves() {
            return Ok(Put::Declined);
        }
        // A signature that isn't its key's is no claim at all
        if let Claim::Sign(sign) = &claim
            && !sign.verify()
        {
            return Ok(Put::Declined);
        }
        let present = if dissolved { self.has_dissolved(&claim)? } else { self.has(key)? };
        if present {
            return Ok(Put::Stored);
        }
        self.db.atomically(|| {
            // Before it's in: a tomb takes a dissolved certificate with it
            let authorizing = self.changes_who_is_authorized(&claim)?;
            self.insert(&claim, (!dissolved).then_some(key))?;
            let reauthorized = authorizing && self.reauthorize()?;
            self.public_changed(&claim, authorizing)?;
            self.kept_changed(&claim, reauthorized, false)?;
            Ok(Put::Stored)
        })
    }
}

impl RefIndex for ClaimStore {
    /// Claims with a link to the multihash, as a target, what they're
    /// into, or what they set an anchor to.
    fn backrefs(&self, key: Key<'_>) -> Result<Vec<Multihash>> {
        let mut stmt = self.db.conn().prepare_cached(
            "SELECT c.id, c.kind, k.multihash FROM multihashes m JOIN claim_targets t ON t.target = m.id
             JOIN claims c ON c.id = t.claim LEFT JOIN multihashes k ON k.id = c.claim WHERE m.multihash = ?1
             UNION
             SELECT c.id, c.kind, k.multihash FROM multihashes m JOIN group_claims g ON g.into_ = m.id
             JOIN claims c ON c.id = g.id LEFT JOIN multihashes k ON k.id = c.claim WHERE m.multihash = ?1
             UNION
             SELECT c.id, c.kind, k.multihash FROM multihashes m JOIN set_claims s ON s.value = m.id
             JOIN claims c ON c.id = s.id LEFT JOIN multihashes k ON k.id = c.claim WHERE m.multihash = ?1",
        )?;
        let rows: Vec<(Id, String, Option<Vec<u8>>)> = stmt
            .query_map([key.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().map(|(id, kind, claim)| key_of(claim, || self.claim(id, &kind))).collect()
    }
}
