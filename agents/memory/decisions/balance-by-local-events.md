---
name: balance-by-local-events
description: "accepted, but for stored wanted copies: audits and trims driven by local events (arrivals, drops, members leaving, sightings ageing) with wanted copies stored per block, in three steps, in place of random samples and DAG walks"
kind: decision
date: 2026-12-02
status: accepted
links: [anchors-are-the-keeps, refcounts-over-dag-walks, copies-are-a-balance, ttl-is-intent, local-value-and-uses, fewer-moving-parts]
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

**The shortcut taken, 2026-12-02.** "Let's take that shortcut and go
on to step 3": the stored values below wait for the refcounts, since
they need the same upkeep (liveness per user from signs, tombs and
devices; anchor views per user; a row per user and block).

**Step 2: wanted copies stored per block (superseded 2026-12-02 by
[[anchors-are-the-keeps]]: copies stop at anchors, and membership is
kept per anchor rather than a value per block).** A block's wanted copies is
the most of its own keeps' and its parents' (anchors' parents being
their history). A keep added pushes the value down, stopping where it
changes nothing; a keep removed has each block below work its value out
again from its direct parents. This replaces `copies_wanted`'s walk
(68% of the daemon's time on ender, 2026-12-02), and the same shape
replaces `visible_to_others`' walk. A schema change, planned with the
refcounts ([[refcounts-over-dag-walks]]).

**Step 3, order (done 2026-12-02).** Fill, the one global input, is
met by order: trims walk from the least used up, each where the last
left off, never used first by id, then by a rank in `uses`
(`ln(count) + at/ttl`, which orders as the fading counts do at any
time, so its index is written only with the count; SCHEMA 15). No
random sample in trim; every block is looked at once a time round.

**Step 3, one trickle judging both ways (done 2026-12-02).** "Great,
let's continue to the combined trickle." Each tick takes the next page
of the walk and weighs it both ways: audited for a copy more, trimmed
for one fewer when a trim's due (`trim::pause`, the share the last let
go of), a whole batch then. The page replaces the audit's random sample
(every block once a sighting's life, now exactly) and trim's own timer
in the daemon. Where the walk is lives in `audit_state`, so restarts
don't starve the most-used end. Merged by schedule and queue, not by
protocol: adverts and trim intents are as before, so machines needn't
update together. One protocol would still be fewer moving parts, if
ever wanted.

**Sightings, toward fewer (done 2026-12-02).** A copy newly sighted
elsewhere of a block held here queues it (in memory, bounded) for the
next trim, which takes up to half its batch from the queue. Events from
keeps and anchors changing wait for [[anchors-are-the-keeps]].
