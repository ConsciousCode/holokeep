---
name: a-remote-volume-made-every-file-op-slow
description: "on the Drive volume (rclone), each file read or write is a network round trip: re-listing .identity read 936 files at startup (9.5 min, node unreachable), and trim moved blocks onto it inside the write transaction (86 s holds), until an unguarded step died on 'database is locked'"
kind: lesson
date: 2026-12-30
status: current
guard: a_dissolved_claim_known_by_its_name_isnt_read_again (src/store/tests.rs); no test yet for uploads outside transactions or the trim's time limit on moving
links: [a-drive-volume-is-flatfs-through-rclone-first, transaction-size]
modified: 2026-12-30
metadata:
  type: feedback
---

**What happened.** The day miny's Drive volume went live, `hk node status`
said its node wasn't running while systemd said it was. Startup re-listed
every shard; in `.identity` that read each file to learn which dissolved
claim it held, one download apiece, 936 of them, about 9.5 minutes before
the node listened. Once up, trimming moved blocks onto Drive with
`move_to`, which wrote each one inside `db.atomically`: up to 64 MiB of
uploads at ~0.7 MB/s holding the write lock (seen at 86 s). The lost
scan's `forget_gone_kept` had no busy guard, so its "database is locked"
ended the process, and systemd started the 9.5 minutes again.

**The rule.** Code written against a local disk assumes a file op costs
microseconds; on a remote volume it costs a round trip. Never do file
I/O on a volume inside a transaction; never read a file to learn what a
cache already knows by its name; bound by time, not bytes, what a step on
the node's loop does to a volume. And every step on the loop that touches
the database goes through `unless_busy`.

**Later (0.23.8).** Catch-up had the same flaw: `Catalog::catch_up` ran
every store's listing inside one `reading_first` transaction, which took
the write lock at its first write and kept it through every listing
after. Now each shard is listed with no transaction open and recorded in
its own; recording changes only what's still cached as it was before the
listing, so this node's own puts and forgets meanwhile stand. Guard:
`whats_done_here_while_a_shard_is_listed_stands` (src/store/shards.rs),
checked to fail without the guard.

**And later (0.23.9).** On 0.23.8 miny's audit still held the database
for 4+ minutes: `copy_onto` wrote the block before its transaction, but
`carry_claims`, inside it, wrote the block's claims onto Drive too, and
`Audit::start` made such second copies for every block of its sample,
with no time bound. Claims are now put before the transaction and only
recorded in it, and an audit settles copies here for at most `HELD`.
Guard: `whats_copied_to_a_volume_is_put_with_no_transaction_open`
(src/store/tests/room.rs), a store that counts puts made with a
transaction open; checked to fail without the fix. Found by the main
thread's wchan, `request_wait_answer` (waiting on FUSE), and rclone's
log showing `.identity` writes between blocks.
