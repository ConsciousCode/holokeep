---
name: a-wrapper-hid-the-batch
description: "0.22.15's parallel put_many for flatfs never ran in a real copy: a flatfs volume holds its store in an Rc, whose BlockStore impl forwarded put and put_from but not the new default method, so batches went a block at a time; tests on the bare store passed; and once forwarded, rclone made writes through one .temp folder wait on each other; guards a_store_shared_by_rc_puts_its_own_batches and a timing on Drive"
kind: lesson
date: 2026-12-26
links: [a-drive-volume-is-flatfs-through-rclone-first]
metadata:
  type: project
---

On 2026-12-26 a copy to a flatfs volume was made to write 8 blocks at
once: `put_many` on `BlockStore`, a block at a time by default, written
from 8 threads in `ShardStore`. The unit test called the `ShardStore`
itself and passed. On Drive the 100 MB copy took 113 s, as before.

`Volume::flatfs` holds the store as `Rc<ShardStore>`, and the blanket
`impl BlockStore for Rc<T>` forwarded `put` and `put_from` only. A new
trait method with a default is silently not forwarded by such a wrapper,
so every real copy got the default. Guard:
`a_store_shared_by_rc_puts_its_own_batches` (red without the forwarding).
**When adding a defaulted trait method, grep `impl.*Trait for` for
wrappers that forward the others.**

Forwarded, it still gained nothing on Drive (26 s against 29 s, every
shard made). Plain `cp`+`mv` showed it was rclone's: files made in or
renamed out of one folder wait on each other, and every write went
through `.temp`. Writing each first in its own shard, as `.put-…`, made
8 at once 2.7 times as fast with the shell, and the copy 13 s (0.22.16).
Check: the same copy timed on Drive with every shard made; no unit test
can see rclone's locking.
