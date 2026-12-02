---
name: whole-file-cids
description: "`Same` claims bridge whole-file CIDs to blocks verified one at a time"
kind: decision
date: 2026-10
status: current
links: [stores-intern-per-database]
modified: 2026-10-01
metadata:
  type: project
---

**Decision.** Kept files (contiguous in the shards) say `Same`: a
whole-file CID is the same as a UnixFS root through the `unixfs` lens. A
`Same` claim always names its lens, and `shard_roots` is kept apart from
the claims.

**Why.** DASL and ATproto name blobs by whole-file CIDs (raw, sha2-256).
The user suspects that shifts weight toward central content servers,
since a whole-file hash can't be checked a piece at a time. A `Same`
claim lets the file be fetched as blocks verified one at a time. A
whole-file CID is also the lowest common denominator between layouts.

**How to apply.** Prefer serving a whole CID by streaming any verified
layout over requiring a whole-blob transfer.
