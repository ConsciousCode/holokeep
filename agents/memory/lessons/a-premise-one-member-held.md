---
name: a-premise-one-member-held
description: "the mesh scenario `lost` flaked for weeks because its premise (a second copy is worthless) was set on one member while each member weighs copies by its own copy-loss; a setting a step relies on must hold on every member that acts on it"
kind: lesson
date: 2026-12-06
status: current
guard: the scenario `lost` restarts every member with the same `--copy-loss`
links: [copies-are-a-balance, scenarios-run-by-name-hid-their-order]
metadata:
  type: feedback
---

**What happened.** `lost` failed about half the full runs, on 0.4.1 as
on 0.5.x, at "one's node to report it". It restarted only one with
`--copy-loss 0.000000001`, so to one a second copy was worth nothing.
Two and three, at the default 0.1, found a second copy of `too` worth
taking with space spare, and one then dropped its own copy as
worthless, so nothing was lost to report. Whether they got there before
the scan was timing.

**What was learned.** The code was right by each member's setting; the
test's premise held on one member only. The kept containers (two and
three holding `too`) showed it, not the logs.

**The guard.** `lost` gives every member the same copy-loss and puts
their flags back after. The wiki's "Replication as a Balance" says
members should agree on `copy-loss`.
