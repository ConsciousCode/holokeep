---
name: an-unanswered-want-was-taken-for-missing
description: "A fetch took a member that left a want unanswered (its connection dropping) for one without the blocks, so a read on miny failed 'not found' for blocks ender held while ender was on a hotspot; no answer says nothing of what a member has; guards a_member_whose_connection_dropped_is_asked_again_once_it_s_back and the mesh scenario rejoined"
kind: lesson
date: 2026-12-25
links: [a-fetch-that-failed-was-kept-as-the-answer, members-dialling-at-once]
metadata:
  type: project
---

On 2026-12-24, `hk cat` of the 71 MB `hk` on miny failed with "5 blocks
aren't here or on any connected member", a different block each run,
though ender held them all. Ender was on airport wifi and then a hotspot.
Two guesses (members answering "missing" for blocks they hold; ender not
among the members asked) were unconfirmable till 0.22.5 logged who was
asked of what; the mesh scenario then showed it at once: a want left
unanswered after 10 s pushed the member into the block's `without`, the
same as a "missing" answer, and with no other holder the block was given
up on. Asking again once wasn't enough either: the connection still
seemed up, so the retry went down the same dead link.

Since 0.22.8 an unanswered want marks the member gone till it's heard from
(connected again or a ping answered), or a minute passes (`blocks::ANSWER`,
the request timeout); blocks no one else has wait for it; a second
unanswered want for a block counts as missing.

Guards: `a_member_whose_connection_dropped_is_asked_again_once_it_s_back`
(fails with the old rule) and `tests/mesh/run.sh rejoined`, which pauses
the only holder as a fetch starts; run with 0.22.7's `blocks.rs` and
`node.rs` it fails with "not found", one want unanswered.

Two slips on the way, both worth not repeating. `run.sh` builds `hk` from
the working tree itself, so a "red" run against an older `target/release`
tests nothing old: put the old sources back in place, as `git checkout
<commit> -- <files>`, run, then restore. And the scenario first cut one off
with `podman network disconnect`, which the host can refuse at once, so
two sometimes saw one gone before the fetch began and rightly asked no
one: `podman pause` drops packets silently, as a hotspot does, and the
scenario also waits for two to be connected first.
The general rule, as with the job lesson: a failure of the network is not
an answer about the data.
