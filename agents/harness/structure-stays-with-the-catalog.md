---
name: structure-stays-with-the-catalog
description: "holokeep: structure blocks always keep the catalog's copy (it's the index) and are never moved; extra copies may go on other volumes, and claims travel with copied blocks"
kind: decision
date: 2026-12-01
status: current
links: [forms-arent-indexes, bits-and-access, shared-volumes-marked]
from: 2026-12-01-structure-and-superblocks
modified: 2026-12-01
metadata:
  type: project
---

**Decision.** The user: structure is "primarily stored with the catalog
but it can be *replicated* to other volumes when there is insufficient
space among other nodes". It's never moved, since the catalog's copy is
its index (`drop_on` refuses to drop it). An audit that finds no member
for a copy settles for one on another of this machine's volumes, and
trim thins that extra copy (`thin_structure`) once it isn't worth its
space.

Claims go with what they're about (`carry_claims`, on `copy_onto` and
`move_to`), signers' device certificates too. Dissolved claims go as
flatfs files named by their identity CIDs, read back by catch-up and
`reindex`, never recorded as placements. A test rebuilds a catalog from
such a volume alone and finds the keeps.

**Why not index-free volumes for structure.** Its index would be most of
it again (decided 2026-11-30).
