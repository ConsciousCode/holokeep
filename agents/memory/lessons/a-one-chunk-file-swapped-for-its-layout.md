---
name: a-one-chunk-file-swapped-for-its-layout
description: "Small files whose only block was on another member read as Input/output error through the mount: the fetch swapped the block's CID, a one-chunk file's whole-file CID, for the layout here said to be the same, so it fetched nothing and said nothing was missing"
kind: lesson
date: 2026-12-10
status: current
guard: unit tests a_one_chunk_files_leaf_is_fetched_though_its_layout_is_here and a_one_chunk_files_leaf_no_member_has_is_said_missing (each fails with its check taken out)
modified: 2026-12-10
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
