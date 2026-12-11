---
name: paths-everywhere
description: "Commands take a CID or a soup path (`./` forces a path), `..` is lexical, `.@@` is a directory's versions, and tags go in xattrs"
kind: decision
date: 2026-12-11
status: current
links: [finding-without-hierarchy]
metadata:
  type: project
---

**Decision.** Every command naming a block or an anchor takes either a CID
or a path of the soup, as `hk fs` does. Anything with a `/` in it is a
path, so `./<cid>` names a file called that ("./ is a good compromise").
A path to a mount point means the anchor's value, or the anchor itself
where an anchor's asked for. `..` in a path is lexical, as in Plan 9,
which is how the mount takes it too. `.@@` is the versions of the
directory it's in. That is how the root's history is reached, since the
root has no name to put `@@` after; `..@@` isn't needed.

Tags are read and set through extended attributes (`user.hk.tags`, with
`user.hk.anchor.tags` on a mount point, and maybe Dolphin's
`user.xdg.tags`), not through names under `@@`. The user: "Agreed xattr
works better for this." Under `@@`, `name@@/-1` is a file and can't have a
`tags/`, and a second meaning for `@@` would muddle it. Still open: whether
a folder's tags go to its anchor by default.

**Why.** The user noticed that the root's history couldn't be reached,
that `hk fs` refused `..`, and that other commands took only CIDs.

**How to apply.** New commands take a `Named` argument, not a `Link`, when
a path could mean something.
