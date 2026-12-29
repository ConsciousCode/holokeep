---
name: links-name-blocks-or-anchors
description: "`hk fs ln` (0.23.2) links directories and anything under cid/: an anchor or mount point always by a mount point of its anchor; anything else by its block, the names apart after; `--anchor` (the user's name for it, over `--live`) makes a folder an anchor first; `--snapshot` (0.23.3) links an anchor as its value"
kind: decision
date: 2026-12-28
status: accepted
supersedes: []
links: [hard-links-are-second-names, fewer-moving-parts]
from: 2026-12-28
metadata:
  type: project
---

**Decision.** The kernel refuses `ln` of a directory before the mount
sees it, so `hk fs ln <from> <to>` does it from outside, from any path
of the soup, `cid/` and `tags/` included. An anchor or a mount point is
linked by a mount point of its anchor, as the mount's own `ln` of a file
anchor is ([[hard-links-are-second-names]], the user on 2026-12-06:
"hard links to anchors should link the anchor"). Anything else is named
by its block, nothing copied, the names apart after. `--anchor` links a
folder live by making it an anchor of its own first (`fs::promote`),
mounted at both places; it refuses what's under `cid/`.

**Why the flag's name.** I proposed `--live`; the user asked "What do
you think of a more explicit `--anchor` over `--live`? Or does that tie
it too much to the naming of the base primitives?" It was taken: anchors
are already user-facing (`anchors/`, `hk fs anchor`), and the flag names
the side effect, a folder getting its own identity, history and sharing,
which "live" hides. Then "Yes go ahead".

**Caught on the way.** My first build linked a mount point as a snapshot
of its value, against the 2026-12-06 decision; read before committing,
and changed. The user, 2026-12-29: "It makes sense, linking to the
object and not necessarily its contents, but that does mean we still
want a way to snapshot an anchor. Maybe `hk fs ln --snapshot` for parity
with `--anchor`?" Built in 0.23.3; the two flags conflict.

**Guard.** Unit tests `a_link_names_what_s_there_now_from_anywhere` and
`a_link_by_anchor_is_a_mount_point_of_one` (the latter asserts a mount
point is linked by anchor whether `--anchor` is given or not), and
`a_snapshot_of_an_anchor_is_what_it_is_now`.
