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

**And then (0.23.12).** On 0.23.9 miny answered pushes in 5 to 28 s:
`put_block_from` placed a leaf (onto Drive, where space costs least)
inside its transaction. Now the leaf's placed first and recorded after.
Guard: `a_leaf_is_put_on_another_volume_with_no_transaction_open`.
And a start took 24 minutes, listing every shard the node itself had
written to, as its own stamps made them look changed: the user's point,
"shouldn't that be kept with the catalog?". Now a change made here to a
shard as listed (or as last left here) is noted with the mtimes it left
(`shard_ours`), and catch-up takes such a shard's cache as it is. Guard:
`a_shard_changed_only_here_isnt_listed_again`, which makes the shard
unreadable so a listing fails; checked to fail without the skip. What's
left unguarded: another node stamping between this one's read and its
own stamp, a round trip's window, misses that node's block till the
shard changes again (its own catalog has it).

**Corrected (0.23.13).** 0.23.12 noted the shard's combined mtimes as
its own change left them, and the user asked: "does gdrive update mtime
on directories? I thought there was a note awhile back that it didn't."
Checked on miny: right after a write, rclone showed the directory's mtime
as just then (to the nanosecond, so local), and some seconds later what
Drive has, when it was made (02:03:06, for a shard written at 23:40). So
the note never matched on Drive and every shard was listed anyway. Now
`shard_known` keeps the stamp's mtime and the directory's as listed and as
this node left it, and a shard's taken as known while the stamp's
unchanged and the directory's is either. The test sets the directory's
mtime back as Drive does, and fails on 0.23.12's code. Lesson: check a
filesystem's behaviour on the real thing before building on what a note
says it does, and test the shape of that behaviour, not a local disk's.

**Then (0.23.14).** Out of the transaction, answering a push still took
8 to 13 s on miny, holding the loop: each leaf was uploaded on its own.
`answer_push` now verifies all, then `Catalog::put_blocks` has
`place_leaves` write those bound for one filesystem with one `put_many`
(eight writers on flatfs). Guard: `leaves_put_together_are_written_together`.
Uploads still held the node's loop while they ran.

**Then (0.23.15).** Off the loop: `Catalog::start_putting` settles what
needs no writing and hands the rest to an `Upload` (store `Writer`s,
owned blocks, volume labels), which the compiler checks is `Send`, so it
can't hold the catalog's `Rc`s; `spawn_blocking` runs it, and the node's
`select!` takes it back to `finish_push`. `ShardStore::put_many` is the
same three parts (`to_write`, `write_all`, `wrote`) run in one go.
Guard: `leaves_are_uploaded_apart_from_the_catalog` (nothing written till
the upload runs, nothing recorded till it's back).
