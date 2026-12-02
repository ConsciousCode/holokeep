---
kind: decision
date: 2026-10-26
status: current
links: [stores-intern-per-database]
---

**Decision.** One canonical IPLD data model that codecs round-trip
through. Codecs (dag-cbor, dag-json) are hand-rolled on the serde
harness in `src/serde/` and checked against `ipld/codec-fixtures`.
dag-pb converts to and from the model; UnixFS may later be an ADL over
it, as in go-unixfsnode.

**Not to build on.** `src/ipld.rs`, an abandoned experiment that embedded
dag-pb into the type system through telescoping generics.

**Why.** The repo's `Multihash<T>` differs from the ecosystem's
`Multihash<usize>`, so `ipld-core` and `serde_ipld_*` are dev-only
oracles, not runtime dependencies.
