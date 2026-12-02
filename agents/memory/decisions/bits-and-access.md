---
name: bits-and-access
description: "`k_volume` and `k_node`, each worth half; placement per volume"
kind: decision
date: 2026-11-30
status: current
links: [copies-are-a-balance, capacities-are-stated, q-node-measured, structure-stays-with-the-catalog]
modified: 2026-11-30
metadata:
  type: project
---

**Decision.** The wiki's "Bits and access": `k` split into `k_volume`
(bits; permanent loss) and `k_node` (access; usually temporary: a cloud
volume two nodes mount is one copy, two routes). A copy is worth *half*
what it adds to each count (`balance::Counts`), the user's choice over
the wiki's plain sum, so one disk per machine behaves exactly as before
and `copies` keeps its meaning. A new node on a new volume is preferred,
and a second disk is settled for, with no rule saying so (the user's
"prefers k_node, settles for k_volume").

Cost is per volume: a node offers its best value minus marginal cost,
never a summed capacity (that hides a full disk behind an empty one). The
public's share stays node-wide.

**Built in three steps.**
1. Placement per volume (`src/store/room.rs`): new raw leaves on the
   cheapest filesystem with room, after the offset store; fill per
   filesystem (same `st_dev`); trim weighs each copy against its own
   filesystem and moves a copy worth keeping elsewhere (`cheaper_for`,
   `move_to`) before handing it off, never beside a staying copy on the
   same device or disk risk.
2. Counts by volumes and nodes; an audit settles for a second copy here
   (`settle_here`), and trim's `thin` lets it go alone. `hk volume
   replicate` is gone (the user's choice); `hk volume copy` stays.
3. `q_node` measured: [[q-node-measured]].
