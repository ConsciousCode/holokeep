---
name: bootstrap-peers-to-join-only
description: "Amino's bootstrap peers (mostly RSA) are joined by only while too few peers are kept from last time, and dropped once 20 others are known; peers named by key hash (RSA, ECDSA) are never kept to start from; RSA stays supported"
kind: decision
date: 2026-12-05
status: accepted
links: [what-is-public]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** Amino keeps its routing table's peers in `amino-peers` and
joins by them; the bootstrap peers only while fewer than 20 were kept,
dropped from the table once it holds 20 others. A peer whose ID is its
key's hash (RSA or ECDSA) is routed through but never kept to start from.
The `rsa` feature stays.

**Why.** The user: "We should probably add a note somewhere about those
bootstrap nodes that use RSA ... maybe use them to bootstrap and drop
them?", then "Keeping the routing table is a good idea, and I agree that
we can't realistically drop rsa while so many peers use it. Idk maybe a
trust penalty?" A forged bootstrap peer could eclipse a new node; the
harm is bounded to Amino, the public tier.

**How to apply.** Not keeping hashed peers is the trust penalty. A
stronger one (evicting them from buckets) would cost routing reach.
