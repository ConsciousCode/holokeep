---
name: transaction-size
description: "holokeep: a transaction need only be as big as it takes to keep states valid; batch for performance, not by reflex"
kind: decision
date: 2026-11-06
status: current
links: []
modified: 2026-11-06
metadata:
  type: project
---

**Decision.** A transaction need only be as big as it takes to keep
states valid. Batch for performance, not by reflex.

**Why.** Long locks hurt everything beside them, and leftover
unreferenced blocks are harmless: a retry skips them, collection takes
them.

**How to apply.** Ask what invalid state a split could expose (a leaf
placed before its range is known, say) and make only that atomic. Files
over 10 GB are expected to be common; a heavy load is a few hundred big
videos, which needn't be super optimized.
