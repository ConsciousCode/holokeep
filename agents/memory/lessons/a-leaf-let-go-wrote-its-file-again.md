---
name: a-leaf-let-go-wrote-its-file-again
description: "theseus's node stood still up to 35 s at a trim: letting go of one leaf of a file kept whole wrote every other leaf out as a file of its own, synced, inside the event loop; now a hole's punched where the leaf was (0.10.0)"
kind: lesson
date: 2026-12-15
status: current
guard: unit tests a_leaf_going_leaves_a_hole_in_its_kept_file, a_leaf_going_splits_its_kept_file (where there are no holes), expiring_waits_for_as_long_as_it_takes
links: [every-tomb-read-to-connect, a-folder-noticed-for-each-file]
metadata:
  type: feedback
---

Dropping 1 MB of a 600 MB kept file took 5.1 s on theseus's SSD, and
wrote the other 572 MB again; its biggest kept file is 1.26 GB, in over a
thousand pieces. Every ten minutes `rehome` put files whole again, 3.3 GB
in an hour, for the next trim to take apart. It's 3.9 ms now, the rest of
the file untouched: see the wiki's Storage, "Letting go of part of a file".

Beside it, an audit noted each of a member's sightings by itself, writing
each again in two indexes though only its time had changed (256 in about
100 ms, now 2 to 3), and each audit went through every sighting for old
ones (250 ms), which now waits 100 times as long as it took.

**Why:** "leaves let go of together cost nothing to move" was true, and
said beside the code; that trims seldom take a file's leaves together
wasn't.

**How to apply:** what's done for one block should cost what the block
does, not what its file or the table does. And what can't be undone, as a
file deleted or a hole made, comes after a commit that's on the disk
(`Db::durably`): other commits here aren't synced, so a power cut can
forget one and leave the database saying something's where it was.
