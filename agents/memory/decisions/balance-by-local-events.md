---
name: balance-by-local-events
description: "proposed: audits and trims driven by local events (arrivals, drops, members leaving, sightings ageing) with wanted copies stored per block, in three steps, in place of random samples and DAG walks"
kind: decision
date: 2026-12-02
status: proposed
links: [refcounts-over-dag-walks, copies-are-a-balance, ttl-is-intent, local-value-and-uses, fewer-moving-parts]
from: 2026-12-01-trim-scans
modified: 2026-12-02
metadata:
  type: project
---

**Proposal.** Audits and trims look at a block when something local says
its balance may have moved, not because a random sample picked it, and
judging a block reads stored values, not a walk up the DAG. The user
asked for it ("Could audit keep track of just blocks it thought were
under-replicated and update when nodes come and go?", and trimming as a
trickle), and said why: "I anticipate any non-local effects like walking
the DAG are going to cause issues long-term." Three steps, each standing
on its own.

**What moves a block's balance, and the event for it.**

| Cause | Event |
|---|---|
| it arrives here | the fresh cursor (already) |
| a member drops its copy | `Dropped`, into the suspects (already) |
| a member leaves | its sightings name exactly what it held |
| a sighting ages | sightings by when they were seen |
| a keep or anchor changes the copies wanted | none yet: the walk (step 2) |
| a copy lost silently elsewhere | its sighting ages, unrefreshed |
| the node fills, so space costs more | global: an order, not a sweep (step 3) |

**Step 1 (done 2026-12-02): suspects fed by members leaving and
sightings ageing.** A `suspects` table (SCHEMA 14), fed by `Dropped`,
`forget_peer` and `expire`, read a page a tick and cleared once the
audit's started; `REVISITS` 8 to 1. What a
departed member held, and what's sighted only long ago, is queued to be
audited, paged in by the trickle; the random sample shrinks to what no
event covers.

**Step 2, first part (done 2026-12-02): no walk where nothing could
change the answer.** Trim and audits only need a number, and while no
keep states a count (`keep_copies` empty, as on ender, 11 keeps) every
block's is the default whatever reaches it: `copies_target` returns it
without walking (6.4 s to under 1 ms a batch). `visible_to_others`
walks only if some keep counts for another user. The walks remain for
repos with `--copies` keeps, another account's keeps, and `hk dag
health`, which tells "kept" from "not".

**Step 2: wanted copies stored per block.** A block's wanted copies is
the most of its own keeps' and its parents' (anchors' parents being
their history). A keep added pushes the value down, stopping where it
changes nothing; a keep removed has each block below work its value out
again from its direct parents. This replaces `copies_wanted`'s walk
(68% of the daemon's time on ender, 2026-12-02), and the same shape
replaces `visible_to_others`' walk. A schema change, planned with the
refcounts ([[refcounts-over-dag-walks]]).

**Step 3: one trickle judging both ways.** A block's worth against its
space can tip toward a copy more or one fewer, so audit and trim become
one trickle over one queue. Fill, the one global input, is met by
order: trim takes from the least-wanted end of an index on `uses`
([[local-value-and-uses]]), not a random sample.

**Open.** Whether step 3 keeps any random sample at all, as a check on
what no event covers.
