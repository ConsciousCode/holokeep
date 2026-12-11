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

Tags are read and set through extended attributes, not through names
under `@@`. The user: "Agreed xattr works better for this." Under `@@`,
`name@@/-1` is a file and can't have a `tags/`, and a second meaning for
`@@` would muddle it. The tag attribute is `user.xdg.tags`, the one Dolphin
and Baloo already use, so the file manager is a tagging tool with nothing
new to learn. Read-only `user.hk.cid` and `user.hk.anchor` say what a path
is. At an anchor's top the tags are the anchor's, because a tag on the
folder's current contents is stranded by the next edit. The user said
"Yes" to that default.

**Why.** The user noticed that the root's history couldn't be reached,
that `hk fs` refused `..`, and that other commands took only CIDs.

**How to apply.** New commands take a `Named` argument, not a `Link`, when
a path could mean something.
