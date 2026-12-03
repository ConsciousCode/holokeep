---
name: refcounts-over-dag-walks
description: "the user's direction for trim, audits and collection: local events and reference counts, complete because a DAG is acyclic by construction, with corrections for anchors and claims, rather than walking the DAG per block"
metadata:
  node_type: memory
  kind: decision
  date: 2026-12-01
  status: proposed
  links:
    - homeostasis-over-hyperparameters
    - fewer-moving-parts
    - collection
    - union-views-worked-out-whole
    - anchors-are-the-keeps
  from: 2026-12-01-trim-scans
  modified: 2026-12-02T06:01:31.650Z
  type: feedback
  originSessionId: b6ebcb71-b473-4354-9509-33398b151b0d
---

**Decision.** In the user's words: "I'm not a fan of walking the DAG for
just about anything but I think it was added as an easy way to get things
working. My original design leaned into refcounting over DAG being
complete by construction, then adding a correction for anchors and
claims (such as collecting them first) and the whole subgraph would end
up collected over time." The README's "Blocks are reference-counted"
section is that design written out.

**Why.** Trim and collection ask per block whether anything reaches it
(`copies_wanted`, `visible_to_others`, `referenced`: recursive walks up
through links and anchor history). Each costs milliseconds, a batch costs
seconds on the daemon's one loop, and the cost grows with the repo. On
2026-12-01, ender's daemon sat at 40–100% CPU trimming; after the
per-key scans were fixed, `copies_wanted` is still 4.4 s of each
512-block batch.

**Widened, 2026-12-02.** "I anticipate any non-local effects like
walking the DAG are going to cause issues long-term." The user asked
whether audits could keep track of just the blocks they think are under
replicated, updated as members come and go, and to look into trimming
as a trickle. So the direction covers audits and trims too: work
driven by local events, not sweeps or walks.

**Taken further, 2026-12-02.** [[anchors-are-the-keeps]] (proposed):
anchors are held till tombed, beside keeps, so the correction for
anchors is that they're never collected by count at all, and blocks
are counted by (anchor, block) membership kept up at commit.

**Done for keeps and anchors, 2026-12-03.** Phase 2 of
[[anchors-are-the-keeps]]: `copies_wanted`, `visible_to_others` and the
condemn answer are lookups in `kept_reach`/`kept_edges`, kept up as
blocks and claims arrive. `shared_with_acting` and `reached_by_guest`
(what's readable through a shared view, for a guest) still walk up.

**How to apply.** Don't add new walks up the DAG to trim or collection;
reach for a count kept as blocks come and go. "Eventually we may want to
rejigger how trimming works": it's a direction, not yet a plan, so
`status: proposed` till the user takes it up. When they do, it replaces
the walks, and its cost is a count to keep right on every put, drop and
claim.
