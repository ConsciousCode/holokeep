---
name: collection
description: "the holding rule, condemn and ask every member, grace"
kind: decision
date: 2026-10-31
status: current
links: [claims-are-collected, history-is-a-reference, mesh-need-driven-exchange]
modified: 2026-10-31
metadata:
  type: project
---

**Decision.** A keep is only added by a node holding all it keeps (the
holding rule), which makes slipping safe. Collection is top-down: roots
nobody references are condemned, every member (not only connected ones)
is asked, and they're collected after a grace period. Children left with
no references inherit the parent's condemnation time but still need one
round of asking. Only keeps and structure links count as references;
tags and tombs don't. Packs are all or nothing: split when any leaf
goes, no hole punching. Re-keeping uses a Keep's `n` generation; tombs
are kept for history (the user preferred that to deleting them).

**Why.** The user values a guaranteed minimum retention over a purely
stochastic one, and judges liveness by best-effort backreferences, aware
they can slip. So never treat not having heard of a keep as there being
none.

**Later.** Claims became collectable too: [[claims-are-collected]].
