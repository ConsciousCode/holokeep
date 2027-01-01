---
name: a-thread-caught-up-for-everyone
description: The standing jobs' thread reopened the repo every 2 s, and each open caught up with every volume, 8,800 looks through rclone on miny; it was also, unnoticed, the only thing keeping the node caught up with shared volumes
metadata:
  type: lesson
---

On miny, after the resize to 2 GB (2027-01-01), the processor stayed
busy: the amino thread took about a third of it (Amino's now off there)
and the "standing jobs" thread a quarter, waiting mostly on pages read
through the rclone mount. `Catalog::open_repo` catches up with every
attached volume, and that thread opened one every 2 s (`EVERY`), afresh
each time on purpose (so an account that gained a key is seen). On the
Drive volume an open was 8,798 `statx` calls through FUSE and 2.6 s, so
the thread never rested. `strace -f -e trace=%file` of one `hk volume ls`
counted them. Found by sampling `/proc/<pid>/task/*/wchan` and `top -H`,
then reading what the thread does, before adding any logging.

Nothing else in the node caught up: its catalog is opened once. So the
thread that looked like a cost was also, by accident, the node's only
catch-up with what other nodes write to shared volumes.

**Guard:** `a_shared_volume_is_caught_up_with_by_the_nodes_thread_alone`
(0.24.2): `open_repo_as_is` doesn't catch up, the node's "catching up"
thread does, waiting nine times as long as each pass took (at least 2 s).
Commands still catch up as they open, 2.6 s each on miny.

**After, 2027-01-01 (0.24.3, 0.24.4).** With its own thread, miny's
catch-up passes grew from 3 s to 194 s: 43 of 78 gave up on the
database, busy with the standing jobs' whole-table reads (fixed in
0.24.3), and a pass given up on lost every shard it had listed through
rclone, so the next listed them again. Now a busy shard is left for the
next pass and the rest go on; the node starts without catching up; and
commands leave it to the node's thread while it holds the repo's
`catching-up` lock. Guard for the lock: the same test. The per-shard
skip has no test of its own: making the database busy for one shard
and not the next needs a hook nothing else wants.
