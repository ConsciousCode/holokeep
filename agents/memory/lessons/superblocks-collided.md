---
name: superblocks-collided
description: "files on a volume may be written by another machine"
kind: lesson
date: 2026-12-01
status: current
guard: tests/mesh/run.sh shared_volume (both superblocks exist)
links: [superblocks]
from: 2026-12-01-structure-and-superblocks
modified: 2026-12-01
metadata:
  type: feedback
---

**What happened.** The first superblock design wrote one file per
volume. On a volume two machines share, each machine's superblock
overwrote the other's.

**The rule.** One superblock per node, at `.superblocks/<peer ID>`. Any
file a machine writes onto a volume should assume another machine may
write there too.
