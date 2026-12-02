---
kind: decision
date: 2026-11-28
status: current
links: [homeostasis-over-hyperparameters, local-value-and-uses]
---

**Decision.** The user's standing preference: fewer moving parts, a bent
toward modularity, and reusing what's already there.

**Why.** Said when folding the in-memory trim order (`recent.rs`) into
the `uses` table; earlier, the user worried that a table per store would
mean many coupled tables to track.

**How to apply.** Before adding a table, module or setting, look for one
it could extend. When two mechanisms overlap, offer the merge and say
what it would lose.
