---
name: a-one-chunk-file-swapped-for-its-layout
description: "Small files whose only block was on another member read as Input/output error through the mount: the fetch swapped the block's CID, a one-chunk file's whole-file CID, for the layout here said to be the same, so it fetched nothing and said nothing was missing"
kind: lesson
date: 2026-12-10
status: current
guard: unit tests a_one_chunk_files_leaf_is_fetched_though_its_layout_is_here, a_one_chunk_files_leaf_no_member_has_is_said_missing and a_one_chunk_files_missing_leaf_is_missing_not_too_deep (each fails with its check taken out)
modified: 2026-12-11
metadata:
  type: feedback
---

`soup/Games/gb/Bomberman GB (U) [S][!].zip` on ender gave EIO; so did
Castlevania II, Donkey Kong, Donkey Kong Land 2: the open "Donkey Kong
Land / Double Dragon 3" item. `hk cat` read them fine; the mount
logged nothing.

Each ROM was imported with mode and mtime, so its root is a dag-pb node
of its own wrapping one raw leaf; a file under one chunk's raw leaf is
its whole file's CID. A `same` claim (from keeping it whole) says that
CID is the same as the layout. The mount asks the node for the leaf;
`Fetch::plan` first swaps any whole-file CID for its layout, here the
root ender already had, so the fetch skipped it: `fetched 0`, nothing
missing. The read then found no bytes: EIO. The same swap on a member's
"missing, but it's the same as…" answer ended the fetch there instead
of asking the next member.

Fixed in 0.8.21: neither swap happens when the layout here links to the
CID itself (`links_to`).

How it was found: asking the daemon over its socket as the mount does
(`fetch-blocks <cid>` → `fetched 0`, instantly), then `has` false in
the database while `plan` skipped it, then the swap. Still silent: the
mount's fetcher counts any answer as success, and `store_errno` turns
every store error into a bare EIO without logging it.

The same collision again in 0.8.26, in `export::load`, which reads a
whole file's CID through its layout when the block isn't here. With a
one-chunk file's leaf gone, the layout's link to the leaf was swapped
for the layout again, round and round to the depth limit. So
`magiclang/letters-angled.svg`, lost for real, said "DAG too deep"
rather than "not found". `load` now applies the same `links_to` rule. Wherever a
whole-file CID is swapped for a layout, check whether the layout links
to that same CID.
