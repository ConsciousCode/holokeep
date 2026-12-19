---
name: ipld-canonical-model
description: "holokeep IPLD: one canonical data model with hand-rolled codecs on src/serde; src/ipld.rs is an abandoned experiment, never build on it; ecosystem ipld crates are dev-only oracles"
kind: decision
date: 2026-10-26
status: current
links: [stores-intern-per-database]
modified: 2026-10-26
metadata:
  type: project
---

**Decision.** One canonical IPLD data model that codecs round-trip
through. Codecs (dag-cbor, dag-json) are hand-rolled on the serde
harness in `src/serde/` and checked against `ipld/codec-fixtures`.
dag-pb converts to the model (not from it, as nothing needs that yet), and
UnixFS is an ADL over it, as in go-unixfsnode: `src/view.rs`, since
0.15.4 ([[views-start-with-unixfs]]).

**Not to build on.** `src/ipld.rs`, an abandoned experiment that embedded
dag-pb into the type system through telescoping generics.

**Why.** The repo's `Multihash<T>` differs from the ecosystem's
`Multihash<usize>`, so `ipld-core` and `serde_ipld_*` are dev-only
oracles, not runtime dependencies.
