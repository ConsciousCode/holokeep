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

**A lead (2026-12-06, later).** The six are exactly the pages first
snapshotted with underscores (`Data_Soup.md` and so on, 31e9674) and renamed
to spaces on 2026-11-03 (2917351). No page made with spaces from the start
was lost, nor any one-word page. A rename of what the anchor had leaves a
gone mark at the old name and a block mark at the new, and a later write
there shadows the block mark, so marks from those renames may have lived
on for a month. Next: a test that replays that history (base with
`A_b.md`, rename to `A b.md` through the mount, write it, commit, restart
with folding, write another file, commit) and checks `A b.md` survives.

**The replay (same day).** `whats_renamed_then_saved_over_survives_the_first_fold`
replays it: rename, saves in place and by renaming over, commits with
folding off (`Committer::set_folds`), then a mount that folds, another
save, a commit. It passes. It confirms half the suspect: a file saved by
renaming over stays marked gone beneath its working copy, commit after
commit, so ender likely had such marks on those six. What brought them
to the surface at 14:46 is still unknown: anything that takes the working
copy away without clearing marks would. Folding clears them first.

**What to do next time.** Read the mount's log for "marked gone, as":
it names what asked. Restore from `hk fs log`'s version before.

**Two days on (2026-12-08).** The journal has no "marked gone" line since
0.5.11, but that proves little: a save by renaming a new file over a
committed path marks the target gone in `rename` (`mark` is the source's
base, `None` for a new file) without calling `say_gone`, so the suspect
case goes unlogged. The live repo shows it: the wiki anchor has two gone
marks, on `Protected Meshes.md` and `Replication and Retention.md` (two
of the six), each shadowed by a work copy dated 2026-12-06 20:30, when
the pages were restored. Anything that takes those work copies away
without clearing the marks would drop the two pages again. Likely fix:
a commit that imports a work file clears the marks at its path, and
`rename` logs the gone mark it makes.
