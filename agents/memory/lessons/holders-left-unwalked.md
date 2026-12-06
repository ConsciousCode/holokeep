---
name: holders-left-unwalked
description: "after the user was named by a first event (`hk device recovery`, 2026-12-05 about 20:00), 54 of 75 anchors on ender and 55 on theseus had no reach in `kept_reach`, so they held nothing; theseus, whose holdings of what members sent were older than a week, couldn't read `server`'s root (`hk block get`: not found, the mount: a broken symlink); the likeliest cause: `ClaimStore::open` worked out a stale `authorized` table again without walking holders afresh, so a short walk made while it was stale stayed"
kind: lesson
date: 2026-12-06
status: current
guard: unit test `reach_is_walked_again_when_who_is_authorized_is_found_stale_on_opening` (0.5.8: open rebuilds with it); the node walks holders with no reach daily, with its lost scan, and logs how many (should be none); a migration walks every holder afresh once on upgrade (0.5.7); unit test `a_holder_whose_reach_was_missed_is_walked_when_looked_for`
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

**Likeliest cause (0.5.8).** Every path that changes who's authorized calls
`rebuild_kept`, but for `ClaimStore::open`, which called `authorize()` alone
when it found the table stale. Naming the user changed what each build
works out from the same claims: a build before 0.5.0 (first events) counts no
device for a user named by one. So a walk made while the table was as the
other build had it counted no sets, and the build that opened next fixed
the table but not the walk. Anchors set afterwards were walked as they were
set, which is the split. Unproven on the machines (the logs don't show the
order), but the test reproduces the shape: stale table, short walk, reopen,
nothing held; and passes with the fix. The daily guard's log says if
anything else does it.

**What was learned.** An index kept up incrementally needs a cheap check
that it holds, run where someone will see it fail. "Every holder reaches
itself" was such a check, and nothing ran it.
