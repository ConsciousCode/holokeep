---
name: a-set-from-elsewhere-took-what-the-rules-skip
description: "when another device set an anchor, the mount dropped its whole work directory, deleting files the rules skip (*.part), which live only there; 10 partial downloads went on bubby 2026-12-29"
kind: lesson
date: 2026-12-29
status: current
guard: what_the_rules_skip_outlasts_a_set_from_elsewhere (src/mount.rs), whats_kept_aside_is_put_back_beside_whats_there (src/mount/write.rs)
links: [wiki-pages-gone-after-a-fold]
modified: 2026-12-29
metadata:
  type: feedback
---

**What happened.** I removed 82 empty game folders and partial downloads
from bubby's Games anchor with `hk fs rm`. Ten more `.part` files on the
list showed in the mount but `hk fs log` said no version ever had them:
the soup's first rules say `*.part skip`, so they lived only in the work
directory. My set made the mount come into step with "what it's been set
to", and `let_go` renamed the whole work directory aside and discarded
it. Nothing logged their going. They were to be deleted anyway; the next
ones might not have been.

**The rule.** A work directory holds two kinds of thing: what's yet to be
committed, which an import takes in, and what the rules skip, which
nothing else holds. Anything that lets go of a work directory must keep
the second. `Catalog::overlay_skipped` lists it the way `overlay_node`
skips it; `let_go` moves it to `.kept-<anchor>` and back, and `prepare`
puts back what a stopped mount left there.
