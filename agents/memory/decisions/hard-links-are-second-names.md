---
name: hard-links-are-second-names
description: "a hard link in the mount is a second name for what a file is now (its block by a mark, or a copy in the work directory), not a shared inode: later writes don't show through the other name, each counts one link; anchors not yet"
kind: decision
date: 2026-12-05
status: accepted
supersedes: []
links: [fewer-moving-parts, history-is-a-reference]
from: 2026-12-05-users-named-by-first-events
metadata:
  type: project
---

**Decision.** `link` in the mount (0.5.1) gives the file or symlink a
second name in the same anchor: a mark naming the same block if the
anchor already had it, a copy in the work directory if not (filled from
the anchor first, so it has no holes). The names go their own ways
after a write, and each reports `nlink` 1, so nothing claims writes are
shared. Other anchors: `EXDEV`, as for rename. Served anchors: `EPERM`.

**Why.** Moving ad-hoc backups from theseus into the soup, `mv` failed
with "cannot create hard link … Operation not permitted": fuser's
default `link` answers `EPERM`, and `mv` across filesystems keeps hard
links. A shared inode would need one inode reached from several
directory entries, which a directory that's a block of named links
doesn't have. Hard-linked files are nearly always ones nobody writes
again (backup snapshots, git objects), so a second name loses nothing
they need. The user approved: "Yes go ahead and build that, maybe then
we can worry about hardlinking anchors".

**Open.** Hard links across anchors, which the user raised as next.

**Guard.** The unit test `a_hard_link_is_a_second_name_for_what_a_file_is_now`
(fails without the fill) and the mesh scenario `edits` (`mv` and
`cp -a` of a tree with a hard link).
