---
kind: decision
date: 2026-10-27
status: current
links: [ipld-canonical-model, forms-arent-indexes]
---

**Decision.** Multihashes are interned per database, and ids never
cross databases; the multihash is the interchange, and duplication per
database is accepted. It's enough that *an* index can be rebuilt (not
Perkeep-paranoid). Equivalence across hash functions goes through `Same`
claims. Parse, don't verify: strict parsers within one executable,
verifying across boundaries. The offset store never scans for offsets:
only known ones (from import, or a migration via UnixFS block sizes).

**Why.** Assuming attachable local SQLite databases broke the original
prototype.
