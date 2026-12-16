---
name: every-tomb-read-to-connect
description: "each member connecting held the node 3 to 8 s, and each block a trim let go of 17 ms: queries that read a whole table (every tomb, every multihash, every shard file, every sighting) to answer about one thing, and claims read whole only to list their CIDs"
kind: lesson
date: 2026-12-15
status: current
guard: unit tests what_connecting_and_trimming_ask_reads_no_whole_table, whether_a_volume_is_shared_is_looked_up, a_tomb_follows_what_its_gone_claim_was_about
links: [union-views-worked-out-whole, the-planner-started-at-the-wrong-end, a-folder-noticed-for-each-file]
metadata:
  type: feedback
---

ender's loop stood still 3 to 8 s at each of three steps of a member
connecting, and 1 to 25 s at each of its own trims. Timed on a copy of
the database, five causes, all of one kind:

- `claims_following` read every tomb here, 174,000 of them taking back
  old lost reports, to find those about a few grants. What a tomb's gone
  claim was about is inside an identity multihash, where SQL can't look,
  so it's noted in a table now (`tombs_about`, schema 22).
- The grants' evidence was read whole to list its CIDs, twice a refresh:
  58 claims, 31 MB, three being signatures over whole imports.
- `users_of` joined its few users to `multihashes` the wrong way round,
  reading all 1.2 million; `CROSS JOIN` fixes the order.
- `only_kept` asked `NOT IN (SELECT ... FROM shard_files WHERE dir = ?)`,
  which lists every shard file first, 17 ms a block; `NOT EXISTS` looks
  one up.
- `droppable_volumes` scanned every sighting by `label`, 50 ms a trim.
  [[union-views-worked-out-whole]] had said so two weeks before, and it
  was called less often rather than given an index.

After: the grants 434 ms to 0.8, their evidence 2.3 s to 2 ms, a block
let go of 55 ms to under 0.5.

**Why:** each was quick when the tables were small, and every one grew
with use, not with what was asked.

**How to apply:** a query about one key should have no `SCAN`, and no
`LIST SUBQUERY` over a big table, in its plan; add it to the plan tests.
`NOT IN (SELECT ...)` is a list made each time. And read what a log line
counts before saying what it means: "a trim want answered" is a member's
answer arriving, so the node's own trims, where I told the user it was
serving others'.
