---
name: holders-left-unwalked
description: "after the user was named by a first event (`hk device recovery`, 2026-12-05 about 20:00), 54 of 75 anchors on ender and 55 on theseus had no reach in `kept_reach`, so they held nothing; theseus, whose holdings of what members sent were older than a week, couldn't read `server`'s root (`hk block get`: not found, the mount: a broken symlink); how they were missed isn't found yet"
kind: lesson
date: 2026-12-06
status: current
guard: the node walks holders with no reach daily, with its lost scan, and logs how many (should be none); a migration walks every holder afresh once on upgrade (0.5.7); unit test `a_holder_whose_reach_was_missed_is_walked_when_looked_for`
links: [refcounts-over-dag-walks, users-and-devices, commits-read-every-work-file]
metadata:
  type: feedback
---

**What happened.** On theseus `~/soup/server` showed as a symlink to
`/anchors/<id>` that didn't resolve, and `hk block get` of its value said
"not found", though `hk anchor show` had its sets and `hk block where` showed
the block here. `visible` gives an account a block it holds (a holding within
`HOLDING`, a week) or one a holder counting for its user reaches. Theseus's
holding was 13 days old, and the anchor had no `kept_reach` rows at all, not
even its own, which every walked holder has. Both its sets were signed by a
key authorized for the user, so it was a holder, and nothing had walked it.

**How far.** 54 of ender's 75 anchors with sets had no reach; 55 of
theseus's. On each, every anchor last set before a moment had none, and
every one set after had it: ender between 19:50 and 20:04 on 2026-12-05,
theseus between 20:04 and 20:57. That's when the user ran `hk device
recovery`, which names the user by a first event the other machines take up
when they hear. A rebuild on a copy of ender's database walked all 75 (reach
rows 119k to 254k), so the walk is right and its upkeep missed them.

**Not found yet.** Every path that changes who's authorized calls
`rebuild_kept`, but for `ClaimStore::open`, which calls `authorize()` alone
when the table's stale; and naming within one repo keeps the reach as a walk
finds it (the check added to `a_user_named_by_their_root_key_is_named_by_a_first_event_once`).
So it's in the order a member takes the name up from others. A node test of
that order is the next step; the guard's log says when it happens again.

**What was learned.** An index kept up incrementally needs a cheap check
that it holds, run where someone will see it fail. "Every holder reaches
itself" was such a check, and nothing ran it.
