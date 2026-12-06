---
name: hard-links-are-second-names
description: "a hard link in the mount is a second name for what a file is now (its block by a mark, or a copy in the work directory), not a shared inode: later writes don't show through the other name, each counts one link; moves between anchors are renames, by block or moved work file"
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

**Refined (same day).** The user put the principle: "I don't actually
think we should try to pretend this is a normal filesystem and try to
fake mutability like that. If someone hard links to a file in a unixfs
object that isn't itself an anchor, that should be it; it links to that
immutable object. If they want to hard link mutably, they can promote
to an anchor first." A link to an anchor that follows it is a mount
point (`ln -s` to `/anchors/<id>`); copying its CID is a snapshot.

`EXDEV` between anchors is the mount's own choice, not separate
devices (the whole mount is one `st_dev`): it says the move isn't done
as a rename yet, so `mv` copies. 0.5.2 moves a mount point between
anchors as its link: before, `mv` copied the anchor's tree and then
emptied the anchor, as `rm -r` would.

The user, 2026-12-06: "hard links to anchors should link the anchor (so
sets appear in both locations), and hard links to unixfs files should
target their CID regardless of if they are later auto-promoted to anchor
for mutability". Files are never promoted on their own (writing one sets
its enclosing anchor; only directories are detached, by rules, when
made), so the CID rule already held; 0.5.4 links a file anchor as a
mount point. Directory anchors are linked live by symlink, as the kernel
refuses hard links to directories. Write permission as the anchor flag
was considered and not taken: every file in an anchor is writable
through it, and tools chmod freely.

0.5.3 moves anything between anchors as a rename (`rename_between`,
`graft`): what the anchor had with nothing changed under it by a mark,
work files moved into the other work directory with `moved_in_place`
(they still back what they were committed as), directories entry by
entry; open-to-write is `EXDEV`, so `mv` copies. Hard links cross
anchors the same way, copying work files. Overlay marks count as
references for collection, so a block named from another anchor is
held till committed.

**Guard.** The unit test `a_hard_link_is_a_second_name_for_what_a_file_is_now`
(fails without the fill) and the mesh scenario `edits` (`mv` and
`cp -a` of a tree with a hard link).
