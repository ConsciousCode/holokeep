---
name: wiki-pages-gone-after-a-fold
description: "after ender's mount restarted on 0.5.9 (2026-12-06 14:34), the next commit of the wiki (14:46, carrying an edit to Storage.md) dropped six pages; the base it was over had all 21, so gone marks on those six paths existed then; what made them isn't found; restored from history"
kind: lesson
date: 2026-12-06
status: open (folding off outside tests since 0.5.12)
guard: each gone mark is logged with the asking process (0.5.11); unit test `whats_folded_as_a_mount_starts_is_all_there_after` (passes, so it doesn't reproduce the loss); the cause has no guard yet
links: [holders-left-unwalked, a-question-on-an-unchecked-premise]
metadata:
  type: feedback
---

**What happened.** `scripts/snapshot-wiki.sh` deleted six pages from
`docs/wiki`: Anchors and Names, Blocks and CIDs, Data Soup, Keys and Users,
Protected Meshes, Replication and Retention. The wiki anchor's set at
14:46:44 (a second after my edit to Storage.md through the mount) lacked
them; its `prev` was the 14:11 set, whose value had all 21. Every earlier
version had 21. The user hadn't removed them ("Not me: restore them").
They were copied back from the version before (`hk get`), matching
`docs/wiki` byte for byte.

**What's known.** The startup commits of all 49 overlays made no sets; the
wiki's was the only commit after the restart. An import drops an entry of
its base only for a gone mark, so marks for those six paths existed at
14:46. The startup fold clears every mark of an overlay before it moves a
file. No marks are left now, so what they were can't be read back. The
mount logged nothing but the commit. Obsidian wasn't running when looked
at; its recent files list lost and kept pages alike.

**Suspects, unproven.** A rename of a new file over a committed path (how
`sed -i` and editors save) marks the target gone and lets the moved work
file shadow it: under 0.5.8 such marks lived on, shadowed. A fold that
removed the shadowing files without the marks going would give exactly
this, but the code clears marks first, and a test of that state passes.

**What to do next time.** Read the mount's log for "marked gone, as":
it names what asked. Restore from `hk fs log`'s version before.
