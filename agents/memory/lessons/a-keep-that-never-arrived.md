---
name: a-keep-that-never-arrived
description: "a confident wrong diagnosis; two real causes"
kind: lesson
date: 2026-12-01
status: current
guard: src/net/durability.rs claims_are_taken_however_full_a_node_is; src/store/tests.rs claims_found_on_a_shared_volume_are_read_as_claims; tests/mesh/run.sh shared_volume
links: [trim-took-a-shared-volumes-copy, thinning-raced-sightings]
from: 2026-12-01-structure-and-superblocks
modified: 2026-12-01
metadata:
  type: feedback
---

**What happened.** A keep never reached a member that held its target
only on a volume shared with another machine, so that member's account
couldn't read the file.

**How it showed.** The `shared_volume` scenario. My first diagnosis,
"the member only wants claims about blocks it can see", was wrong, and
was said with confidence. The notices protocol already wanted by the
index, which knew the volume's blocks. There were two real causes. A
full node refused the whole push, claims included. And the keep's
signature sat on the shared volume as plain bytes, so the member thought
it had it and never asked, while its claim index lacked it.

**The rule.** Claims need no room (`Push::room_needed`), and catch-up
reads small new blocks and indexes the claims among them (`9e2f3d0`).
Each half was checked by mutation. When a guess turns out wrong, say so
in the report.
