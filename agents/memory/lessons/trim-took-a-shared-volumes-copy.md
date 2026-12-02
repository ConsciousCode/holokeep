---
name: trim-took-a-shared-volumes-copy
description: "loaded volumes aren't all one's own"
kind: lesson
date: 2026-11-30
status: current
guard: tests/mesh/run.sh shared_volume; droppable_volumes in src/store.rs
links: [thinning-raced-sightings, shared-volumes-marked]
modified: 2026-11-30
metadata:
  type: feedback
---

**What happened.** Step 1 of placement per volume counted every loaded
volume as this machine's own, so droppable. On a volume two machines
mount, a trim on one deleted the other's copy.

**How it showed.** The new `shared_volume` scenario, written to look for
exactly this.

**The rule.** A volume another member has been seen holding copies on
isn't droppable, and trim skips a copy on a label a member's grant
names. Checked by mutation: without it, the scenario fails.
