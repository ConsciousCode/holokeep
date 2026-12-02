---
name: fewer-moving-parts
description: "the user prefers fewer moving parts: extend an existing table, module or setting before adding one, and offer to merge mechanisms that overlap"
kind: decision
date: 2026-11-28
status: current
links: [homeostasis-over-hyperparameters, local-value-and-uses]
modified: 2026-11-28
metadata:
  type: feedback
---

**Decision.** The user's standing preference: fewer moving parts, a bent
toward modularity, and reusing what's already there.

**Why.** Said when folding the in-memory trim order (`recent.rs`) into
the `uses` table; earlier, the user worried that a table per store would
mean many coupled tables to track.

**How to apply.** Before adding a table, module or setting, look for one
it could extend. When two mechanisms overlap, offer the merge and say
what it would lose.
