//! What's made from what, as rows (`claim::Derive`), found from either end.

use super::{ClaimStore, Error, Id, LIVE, NAME, Result};
use crate::claim::{Claim, Derive};

fn read(data: &[u8]) -> Result<Derive> {
    match Claim::parse(data) {
        Some(Claim::Derive(derive)) => Ok(derive),
        _ => Err(Error::Invalid { store: NAME, reason: "a derive claim that isn't one".into() }),
    }
}

impl ClaimStore {
    /// The derivation in a row.
    pub(super) fn derive(&self, id: Id) -> Result<Derive> {
        let data: Vec<u8> = self.db.conn().prepare_cached("SELECT data FROM derive_claims WHERE id = ?1")?.query_row([id], |row| row.get(0))?;
        read(&data)
    }

    /// The derivations that count for the acting user: of a block, as what
    /// was made, or as what it was made from.
    pub(in crate::store) fn derives_on(&self, block: Id, as_source: bool) -> Result<Vec<Derive>> {
        let (from, at) = if as_source { ("derive_from t", "source") } else { ("claim_targets t", "target") };
        self.derives(&format!("{from} CROSS JOIN claims c ON c.id = t.claim CROSS JOIN derive_claims d ON d.id = c.id WHERE t.{at} = ?1"), [block])
    }

    /// Every derivation that counts for the acting user.
    pub(in crate::store) fn all_derives(&self) -> Result<Vec<Derive>> {
        self.derives("derive_claims d CROSS JOIN claims c ON c.id = d.id WHERE 1", [])
    }

    fn derives(&self, among: &str, bound: impl rusqlite::Params) -> Result<Vec<Derive>> {
        let rows: Vec<Vec<u8>> = self.db.conn()
            .prepare_cached(&format!("SELECT DISTINCT d.data FROM {among} AND {LIVE} ORDER BY d.id"))?
            .query_map(bound, |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter().map(|data| read(data)).collect()
    }
}
