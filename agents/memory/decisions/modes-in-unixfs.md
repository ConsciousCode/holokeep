---
name: modes-in-unixfs
description: "a file's mode and mtime are kept in UnixFS, on each committed file's root as Kubo's --preserve-mode/--preserve-mtime write them, not per path outside the DAG; the work file's owner keeps read and write, so a mode taking those away is kept as 0600"
kind: decision
date: 2026-12-06
status: accepted
supersedes: []
links: [history-is-a-reference, fewer-moving-parts]
from: 2026-12-06-modes
metadata:
  type: project
---

**Decision.** What the mount commits from a work directory keeps each
file's mode (permission bits, 0644 written too, as Kubo writes it) and
mtime (seconds, nanoseconds if any) on the file's root (0.6.0). A file of
one chunk becomes a dag-pb node over its raw leaf. The mount shows them,
`chmod`/`touch`/create set them, `hk get` writes them out (never setuid,
setgid or sticky). `unixfs_nodes` holds them as columns (SCHEMA 20).

**Why.** The user, asked whether to record them in UnixFS or keep them
beside the DAG (the README's planned "Times (mtime) per path, outside the
DAG"), chose "Record them in UnixFS". It travels with the data, Kubo
reads it, and needs no second store keyed by path.

**What it costs.** A `chmod` or `touch` makes a new root over the same
leaves. Kubo refuses metadata with raw leaves, so the roots' CIDs aren't
what `ipfs add --preserve-*` makes, though the bytes of a root match
Kubo's form. The mount itself must read and write its work files, so the
work file always keeps the owner's read and write: 0400 is kept as 0600.
The structure tables had to take the metadata: `file_root`, keeping a
file whole, finds roots only in `unixfs_nodes`, and nodes declined there
were kept as raw blocks (their links still in `refs`).

**Directories' mtimes** (0.12.6, 2026-12-17) go the same way. Every directory had
shown when the mount started, whatever was done in it, which the user noticed
("modifying directories doesn't seem to update their mtimes, I think that would
help with programs like Obsidian"). The time is on the directory's root:

- It moves when the names in it change. That gives the directory a new block
  anyway, so saying when costs none.
- A temporary file that comes and goes moves what's shown and commits nothing,
  or every editor's save would be a version. So a `touch` forwards alone isn't
  committed either; one backwards is, as `cp -a` and `rsync -a` do last.
- Merging takes the latest any side gave it, so it's never in conflict.
- Copying a file into the work directory puts back the times of the directories
  over it, since opening a file changes nothing in them.
