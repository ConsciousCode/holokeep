---
name: a-blob-that-was-its-own-block
description: "rehoming a one-chunk file deleted it: the whole file and its one block hash alike, and the shards keep blobs and loose blocks at the same path"
kind: lesson
date: 2026-12-09
status: current
guard: unit tests a_file_of_one_leaf_in_the_shards_is_left_as_it_is, ranges_of_kept_files_that_are_gone_are_forgotten
modified: 2026-12-09
metadata:
  type: feedback
---

Rehoming keeps a file whole in the shards and lets its leaves go as
blocks. A file of one raw leaf under a dag-pb node hashes, whole, to that
leaf's multihash, and the shards keep whole files and loose blocks at the
same path, `<shard>/<multihash>.data`. So `persist` found "the blob"
already there (the leaf itself), and letting the leaf go removed it. The
catalog still said the block was here (a range into the gone file), so
nothing fetched it back: ender had 35 such blocks, 16 MB, by 0.8.10.
Found by the user, reading a file that wouldn't open, and another
session's reading of the code; confirmed by a test that failed first.

**Why:** content addressing makes things equal that look different. Two
stores sharing a namespace collide exactly where their contents coincide,
which is rare, so it hid.

**How to apply:** where something is written and then something else is
deleted, ask whether the two can be the same key. A record that says a
thing is here when it isn't is worse than a missing one: it stops the
fetch that would mend it, so give such records a sweep that checks the
ground (`forget_gone_kept`, before each lost scan).
