---
name: history-is-a-reference
description: "holokeep: an anchor's live history is let go of only explicitly (hk anchor forget --before); never add age-based expiry; an unkept anchor's sets may be collected"
kind: decision
date: 2026-11-06
status: current
links: [claims-are-collected, anchors-are-the-keeps]
modified: 2026-12-02
metadata:
  type: project
---

**Decision.** An anchor's history counts as a reference. *Live* history,
the past of an anchor that's still kept, is let go of only explicitly
(`hk anchor forget --before`). Filesystems that only grow are acceptable
(Plan 9's Venti).

**Why.** Old versions may be big or small, useful or not, and that can't
be told in advance. See [[old-versions-condemned]].

**Refined 2026-11-30.** What's ruled out is dropping sets older than a
fixed time by itself: a causal hash chain keeps the whole history live.
Once nothing keeps or links to an anchor, its sets may be collected with
it. Per-anchor retention policies must be opt-in.

**Refined 2026-12-02.** An anchor now stands till it's tombed (`hk
anchor rm`), kept or linked or not ([[anchors-are-the-keeps]]): its
sets go when tombed, not when nothing keeps or links to it.
