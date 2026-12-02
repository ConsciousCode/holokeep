---
name: shared-volumes-marked
description: "blocks found that this node didn't put mark a volume never droppable"
kind: decision
date: 2026-12-01
status: current
links: [thinning-raced-sightings, trim-took-a-shared-volumes-copy]
from: 2026-12-01-structure-and-superblocks
modified: 2026-12-01
metadata:
  type: project
---

**Decision.** A volume where catch-up finds blocks this node didn't put
there is marked `shared` (a column on `volumes`, SCHEMA 13) and is never
droppable.

**Why.** Thinning asks no one, so on a shared volume it raced the
sighting guard: [[thinning-raced-sightings]].

**Cost, accepted.** A volume carried over from another machine, or
attached by a restored node, counts as shared too. That costs room,
never data. Nothing unmarks a volume yet.
