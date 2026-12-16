---
name: a-repeated-block-read-32-gb-again
description: "theseus's node waited a second at a time for 3.5 min after each restart: the mount committed 17.7 GB of disc images again, as a file with a block in it twice was never known as unchanged, and an import holds the write lock through a file"
kind: lesson
date: 2026-12-16
status: current
guard: unit tests a_file_with_a_block_again_is_read_once, a_file_with_a_block_again_is_known_as_unchanged
links: [a-leaf-let-go-wrote-its-file-again, every-tomb-read-to-connect]
metadata:
  type: feedback
---

`offset_ranges` has each block once per file, so the ranges of a file that
has one again don't cover it. The check for "unchanged" wanted them to, and
the comment said such a file was rare. 15 of theseus's GameCube images are
so, up to 1.2 GB of 1.4 of them padding. Where a block's there again, it's
compared with its first place (0.10.2). That only took the stall from 3.5
min to 2: the places to compare are most of such a file, as the line above
says, and I'd written it without seeing that it undid the fix. Since 0.11.0
what such a file was imported as is noted (`external_roots`), so it's read
once, and then not till it changes. It isn't in `shard_roots`, though that's
the same fact for kept files: a blob there is taken for a kept file and left
out of the blocks, which a file of one block would be hidden by.

The sign was in the numbers: stalls of 1001 to 1006 ms are the node's wait
for the write lock (`WRITER_WAIT` in `src/net/daemon.rs`), not work of its
own. I'd read them as slow handlers.

**Why:** "rare" was a guess about what people keep, written as a fact.

**How to apply:** a stall that's always the same length is a timeout: find
what it waits on. An import still holds the lock through each file it reads,
so a new big one will do this once.
