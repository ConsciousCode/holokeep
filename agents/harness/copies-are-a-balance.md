---
name: copies-are-a-balance
description: "holokeep: how many copies a block has is a balance of a copy's worth q^(k−n) against space's cost p/(1−p), not a fixed count; k counts members, not tolerance"
kind: decision
date: 2026-11-28
status: current
links: [homeostasis-over-hyperparameters, bits-and-access, capacities-are-stated, local-value-and-uses]
modified: 2026-11-28
metadata:
  type: project
---

**Decision.** How many copies a block has is a balance, not a count (the
wiki's "Replication as a Balance"). Space costs a volume `p/(1−p)`, where
`p` is what's stored on its filesystem over the capacities stated there.
A block's `k`-th copy is worth `q^(k−n)`, where `n` is its `copies` and
`q` the chance of losing a copy (`copy-loss`, 0.1). A copy is added
where its worth is at least the member's cost, and dropped where its
worth is below the cost here. Both count the block as stored, which is
what stops flapping.

**Why.** A count can't trade space against safety; a balance can.

**Details.** `k` is how many members hold a copy (a shared volume label
counts once), not tolerance: see [[tolerance-made-copies-worthless]].
Risk classes are kept out of the balance on purpose. A node whose fill
isn't known (no volume with a capacity, as in the in-memory node tests)
costs 1, so `copies` acts as a count there.

**Not built.** Estimating `q` from losses (a Beta prior
`(lost+1)/(seen+10)` over the `TTL`). The user doubts it's worth it:
losses are rare and catastrophic.
