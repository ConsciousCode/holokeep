---
name: q-node-measured
description: "from connections, prior worth one member-`ttl`"
kind: decision
date: 2026-11-30
status: current
links: [bits-and-access]
modified: 2026-11-30
metadata:
  type: project
---

**Decision.** `q_node`, the chance a node's copy is out of reach, is
measured from connections, not sightings (`net/presence.rs`). Per member
of the mesh: time watched and time away from here, both fading over the
`ttl`, in a `presence` table keyed by mesh. `q_node` is away over
watched, summed, with `copy-loss` as a prior worth *one* member-`ttl`. A
gap over 5 minutes between looks (this node off) counts for no one.
Clients don't count. `q_volume` stays `copy-loss`.

**Why a prior of one, not the wiki's ten.** The fading caps each
member's data at one `ttl`, so a prior worth ten would never be
outweighed.
