---
name: commits-read-every-work-file
description: "an overlay commit re-hashed every file in its work directory, and the mount's start-up commit ran inside FUSE init holding the database, so theseus, with 58 GB of work files, hung `ls ~/soup` and starved its node for most of an hour after each restart; a cost that grows with what's kept, not with what changed, hides till the hoard is big"
kind: lesson
date: 2026-12-06
status: current
guard: unit tests `whats_committed_and_unchanged_isnt_read_again` (overlay) and `whats_left_uncommitted_is_committed_as_the_mount_serves` (mount); `hk node doing` to see it if it comes back
links: [transaction-size, a-premise-one-member-held]
metadata:
  type: feedback
---

**What happened.** On theseus `ls ~/soup` hung, and a symlink to an anchor
showed broken: the anchor's sets were there but not its root block. The
mount, 16 minutes after a restart, was in D state on its only thread,
having read 17.6 GB, with a work file open. `/proc/locks` showed it held
the database's write lock (byte 120 of `blocks.db-shm`), and the node's
log was all "waits, the database being busy". So blocks members sent
couldn't be written either.

**Why.** Watches reused a file's last import when its fingerprint held
(`imported_before`, then `InPlace::again`). The overlay import called
`InPlace::new` without that, so every commit read every work file, and
work files stay as the storage of what they were committed as. Commits
were quick while work directories were small. `recover` ran in FUSE
`init`, before the mount answered the kernel, re-importing every overlay
whole. Neither showed in tests, which have small trees.

**The fix (0.5.7).** A work file is taken as what the anchor had at its
path when its fingerprint still matches a record of it, and that record's
blob's ranges are, in order, the leaves of the anchor's link there. That
ties the record to the base, so an import that was never set (written to
meanwhile) doesn't pass as one that was. A file with a block twice, which
its blob has as one range, is still read. Recovery runs on the committer's
thread through `commit(all)`, taking the lock on changes as any commit
does, while the mount serves.

**What was learned.** Log before guessing held again: `/proc` (state,
wchan, `io`, open fds) and `/proc/locks` told the whole story without
asking either process. That is now `hk node doing`.
