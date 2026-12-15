---
name: a-folder-noticed-for-each-file
description: "fetching a 2 KB file from a member on the LAN took 1-50 s: each block served walked and noticed all structure linking to it (its folder, claims, signatures) inside the node's one loop, so a folder of many files read one by one was walked once per file and wants queued behind it"
kind: lesson
date: 2026-12-14
status: current
guard: unit tests whats_served_is_noticed_together_a_moment_after and whats_noticed_of_what_was_taken_links_only_to_that; the slow-event logs of 0.8.29
modified: 2026-12-15
metadata:
  type: feedback
---

Reading files through the mount that ender didn't hold took 1 to 50 s
each, a 2 KB file included, from theseus 2 ms away. The node's loop is
one thread; answering a want took 840 ms of it on theseus and a push
answered 1.2 s on ender, though the blocks themselves read in 0.05 ms.
The time was `notice_backrefs`, run after each answer and each push
kept: `structure::backrefs` and `structure::notices` over everything
linking to the block, 220 ms a block on ender's SSD, worse on theseus's
laptop disks. A mount reads a folder one file at a time, so the same
folder block was walked and noticed to the same member once per file.
Now what's served is gathered per member and noticed together 250 ms
later (0.8.30), once.

Found by logging before guessing (0.8.29: events holding the node over
250 ms, tasks over 1 s, members slow to answer), then timing each
catalog call on a copy of the database. Two guesses went first: shards
read wrong (it was blocks fetched before I looked, so they looked
held), and theseus's disk writes (they were a mount committing for 3.5
minutes after a restart, real but separate).

Batching only halved it. A day on, with 0.8.31 out, theseus still took
2.8 s (median) to answer a want and spent a third of its loop busy;
each noticing batch cost 1.2 s even on ender's SSD. Timing each call
again on the copy: checking whether a block was a claim took 17 ms
(`ClaimStore::has` rebuilt the claim from its rows), and reading claims
to notice them 39 ms, as they averaged 2.8 MB. Those were signatures:
one signature signs everything a batch claimed, up to 231,744 claims
for one import, so every file's tag led to it, and each notice read it
whole and sent every claim it signs for the member to check. Now `has`
asks for the row, and what's noticed of what a member took goes with
only what it was found by as what it links to, unread (0.8.32): 0.6 ms
a block, 450-byte notices.

**Why:** work proportional to what links to a block, done per block in
a single-threaded loop, multiplies by fan-in and stalls everything else.

**How to apply:** anything the loop does per request should be O(the
request). Work that only needs to happen eventually goes in a batch,
deduplicated, off the answer's path. Check a block's state before
fetching it to look, not after. And look at the sizes, not only the
counts: one block in the walk was a hundred thousand links wide.
