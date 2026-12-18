---
name: parents-are-name-at-caret
description: "`name@^/` lists the folders a block is in, each once however many mount points reach it, named as the folder is; it replaced `name@=/` (links to each copy) in 0.12.11 (2026-12-17)"
supersedes: where-else-is-name-at-equals
metadata:
  type: decision
---

A day after `name@=/` shipped ([[where-else-is-name-at-equals]]), the user
asked: "maybe instead of `@=/` it's `@^/` listing the parents rather than
symlinks to the other dirents of the file? … if we're symlinking the same
file, it's going to tend to have a bunch of conflicts if it's named the
same thing, but parents would tend to be differently named. That would
avoid the mark issues since they would always be directories, so there is
no notion of extensions." And on whether both should stay: "Yeah I think
replacement fits the best". zsh's `^` was no bar: "honestly I don't use
zsh and it doesn't seem like that big of an issue".

**One entry per folder, not per path.** The real soup showed why: the wiki
anchor is mounted at the top and inside an old unmounted anchor, so `@=`
listed one place twice. A folder is keyed by its anchor and path in it,
and shown at its best path (now, then mounted, then first).

**What it costs:** an entry doesn't say what the copy is called in the
folder. The mount gives a file one inode wherever it is, so
`find -L name@^/ -maxdepth 2 -samefile name` finds it.

The rest of the earlier note stands: older versions included through
`@@/`, unrooted places under `anchors/` and kept loose folders under
`cid/`, short names as symlinks, and the index of CID ends deferred to the
next schema change.

**Only in the mount, for now** (the user, 2026-12-18). `hk fs` takes
neither `@^` nor `@@`. Teaching its path lookup both was put off: "the
moving parts argument is compelling", though "the lack of symmetry could
be surprising, so maybe we can keep our eyes peeled for new more general
machinery that could implement both." So a change that gives the mount and
`fs::find` one path lookup is the time to bring them.
