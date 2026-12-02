---
name: homeostasis-over-hyperparameters
description: "the user's founding principle for holokeep: forces that balance and settle by themselves over thresholds to tune; config only states intent"
kind: decision
date: 2026-11-27
status: current
links: [copies-are-a-balance, fewer-moving-parts, ttl-is-intent]
modified: 2026-11-27
metadata:
  type: feedback
---

**Decision.** The user's founding principle: lean into homeostatic,
organic, cybernetic dynamics wherever possible, so the system settles by
itself with as few knobs to tune as can be.

**Why.** Thresholds have to be tuned and go stale. Forces that balance
(memory pressure against replication pressure, say) find their own
level.

**How to apply.** Config is different from a knob: it's an explicit
statement of the user's intent, which can't be derived from anything
else. When adding a setting, ask whether it states intent or merely
tunes a process that could find its own level.
