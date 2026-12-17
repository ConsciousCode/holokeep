//! How often members can't be reached: the chance of a node's copy being
//! out of reach, `q_node`, measured rather than said.
//!
//! A copy guards against two losses (see `balance::Counts`): its volume
//! dying, which is rare and too seldom seen to measure, so `copy-loss`
//! says it; and its node being off or cut off, which is common, and which
//! this node watches happen. For each member it counts the time it's
//! watched it and the time it couldn't reach it, both fading by `e` over
//! the `ttl`, as uses do, so the measure follows how things are lately.
//! `q_node` is the share of the watched time the members were away, with
//! `copy-loss` as a prior worth one member watched for one `ttl`, so it
//! starts where the volumes' chance is and finds its own level as members
//! are watched. Only time this node runs is watched: what it can't see,
//! it doesn't count. See the wiki's "Bits and access", "Two failure
//! rates".
//!
//! It also counts how long each has been away without a break, not fading:
//! one away for the whole `ttl` is *gone*, for a copy seen that long ago is
//! no longer believed in, and what only it might hold isn't waited for.

use std::collections::HashSet;
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use libp2p::PeerId;
use rusqlite::params;

use crate::store::Db;

use super::mesh::Result;

/// The longest gap between two looks that's counted: a longer one, the
/// node off or asleep, is time it couldn't see, and counts as no one's.
const LONGEST: Duration = Duration::from_mins(5);

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |since| since.as_secs_f64())
}

/// Each member's time watched and away, fading, of one mesh.
pub struct Presence {
    db: Db,
    mesh: String,
    ttl: Duration,
}

impl Presence {
    pub fn open(db: Db, mesh: &str) -> Result<Self> {
        db.conn().execute_batch(
            "-- How long each member of each mesh's been watched and away from
             -- here, each fading by e over the ttl, as of when it was last
             -- looked at.
             CREATE TABLE IF NOT EXISTS presence (
                 mesh TEXT NOT NULL,
                 peer TEXT NOT NULL,
                 watched REAL NOT NULL,
                 away REAL NOT NULL,
                 at REAL NOT NULL,
                 PRIMARY KEY (mesh, peer)
             ) WITHOUT ROWID;",
        )?;
        // From before it was counted: anyone away starts from now
        if !db.conn().prepare("SELECT 1 FROM pragma_table_info('presence') WHERE name = 'absent'")?.exists([])? {
            db.conn().execute_batch(
                "-- How long it's been watched away since it was last reached
                 ALTER TABLE presence ADD COLUMN absent REAL NOT NULL DEFAULT 0",
            )?;
        }
        Ok(Self { db, mesh: mesh.to_owned(), ttl: super::durability::TTL })
    }

    /// Fade over this instead.
    #[must_use]
    pub const fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Look at who of these members is connected now, as of `at` (seconds
    /// since the epoch), counting the time since the last look for each:
    /// watched, and away if it isn't connected. Members no longer among
    /// these are forgotten.
    pub fn look(&self, members: &[PeerId], connected: &HashSet<PeerId>, at: Option<f64>) -> Result<()> {
        let at = at.unwrap_or_else(now);
        let ttl = self.ttl.as_secs_f64().max(1.0);
        let longest = LONGEST.as_secs_f64();
        self.db.atomically(|| {
            let conn = self.db.conn();
            let known: Vec<(String, f64, f64, f64, f64)> = conn
                .prepare_cached("SELECT peer, watched, away, at, absent FROM presence WHERE mesh = ?1")?
                .query_map([&self.mesh], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (peer, ..) in &known {
                if !PeerId::from_str(peer).is_ok_and(|peer| members.contains(&peer)) {
                    conn.prepare_cached("DELETE FROM presence WHERE mesh = ?1 AND peer = ?2")?.execute([&self.mesh, peer])?;
                }
            }
            for member in members {
                let name = member.to_string();
                let (watched, away, then, absent) = known.iter().find(|(peer, ..)| *peer == name).map_or((0.0, 0.0, at, 0.0), |&(_, watched, away, then, absent)| (watched, away, then, absent));
                let gap = Some(at - then).filter(|&gap| (0.0..=longest).contains(&gap)).unwrap_or(0.0);
                let fade = (-(at - then).max(0.0) / ttl).exp();
                let here = connected.contains(member);
                let (watched, away) = (watched.mul_add(fade, gap), away.mul_add(fade, if here { 0.0 } else { gap }));
                let absent = if here { 0.0 } else { absent + gap };
                conn.prepare_cached("INSERT INTO presence (mesh, peer, watched, away, at, absent) VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (mesh, peer) DO UPDATE SET watched = ?3, away = ?4, at = ?5, absent = ?6")?
                    .execute(params![self.mesh, name, watched, away, at, absent])?;
            }
            Ok::<_, crate::store::Error>(())
        })?;
        Ok(())
    }

    /// The members gone: watched for a whole `ttl` since they were last
    /// reached, and away for all of it.
    pub fn gone(&self) -> Result<HashSet<PeerId>> {
        let peers: Vec<String> = self.db.conn()
            .prepare_cached("SELECT peer FROM presence WHERE mesh = ?1 AND absent >= ?2")?
            .query_map(params![self.mesh, self.ttl.as_secs_f64().max(1.0)], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(peers.iter().filter_map(|peer| PeerId::from_str(peer).ok()).collect())
    }

    /// The chance of a member being out of reach: the share of the time
    /// watched that members were away, with `prior` worth one member
    /// watched for a `ttl`.
    pub fn q(&self, prior: f64) -> Result<f64> {
        let (watched, away): (f64, f64) = self.db.conn()
            .prepare_cached("SELECT coalesce(sum(watched), 0), coalesce(sum(away), 0) FROM presence WHERE mesh = ?1")?
            .query_row([&self.mesh], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let ttl = self.ttl.as_secs_f64();
        Ok(prior.mul_add(ttl, away) / (watched + ttl))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_away_half_the_time_is_out_of_reach_half_the_time() {
        let db = Db::memory().expect("db");
        let presence = Presence::open(db.clone(), "main").expect("open").with_ttl(Duration::from_hours(1));
        let (a, b) = (PeerId::random(), PeerId::random());
        assert!((presence.q(0.1).expect("q") - 0.1).abs() < 1e-12, "the prior, watched no one");
        // A minute at a time for a day: a always there, b half the time
        let mut at = 0.0;
        for minute in 0..(24 * 60) {
            let connected: HashSet<PeerId> = if minute % 2 == 0 { [a, b].into() } else { [a].into() };
            presence.look(&[a, b], &connected, Some(at)).expect("look");
            at += 60.0;
        }
        // Each is watched about a ttl, faded, against the prior's one
        let q = presence.q(0.1).expect("q");
        assert!((q - (0.1 + 0.5) / 3.0).abs() < 0.02, "{q}");
        // A long gap, the node off, counts as no one's
        presence.look(&[a, b], &HashSet::new(), Some(at + 86_400.0)).expect("look");
        assert!(presence.q(0.1).expect("q") < q, "faded towards the prior, not counted away");
        // Another mesh's node, sharing the database, counts its own
        let other = Presence::open(db, "work").expect("open");
        other.look(&[PeerId::random()], &HashSet::new(), Some(at)).expect("look");
        assert!((other.q(0.1).expect("q") - 0.1).abs() < 1e-12);
        // A member forgotten is no longer counted
        presence.look(&[a], &[a].into(), Some(at + 86_460.0)).expect("look");
        let alone: f64 = presence.db.conn().query_row("SELECT count(*) FROM presence WHERE mesh = 'main'", [], |row| row.get(0)).expect("count");
        assert!((alone - 1.0).abs() < f64::EPSILON);
    }

    /// One's gone once it's been watched away for a whole `ttl` without a
    /// break: not one that keeps dropping out, however often, nor one this
    /// node was off too long to see.
    #[test]
    fn a_member_away_for_a_whole_ttl_is_gone() {
        let presence = Presence::open(Db::memory().expect("db"), "main").expect("open").with_ttl(Duration::from_hours(1));
        let (spotty, dead) = (PeerId::random(), PeerId::random());
        let mut at = 0.0;
        let mut watch = |minutes: std::ops::Range<u32>| {
            for minute in minutes {
                let connected: HashSet<PeerId> = if minute % 10 == 0 { [spotty].into() } else { HashSet::new() };
                presence.look(&[spotty, dead], &connected, Some(at)).expect("look");
                at += 60.0;
            }
            at += 604_800.0;
            presence.gone().expect("gone")
        };
        assert!(watch(0..50).is_empty(), "not for long enough yet");
        assert!(watch(50..55).is_empty(), "a week off isn't a week watched");
        assert_eq!(watch(55..70), [dead].into(), "and not the spotty one, away nine minutes in ten");
        presence.look(&[spotty, dead], &[dead].into(), Some(at)).expect("look");
        assert!(presence.gone().expect("gone").is_empty(), "back, it counts again");
    }
}
