---
name: mesh-relays
description: "circuit relay v2 and DCUtR over TCP; the relay is a full member"
kind: decision
date: 2026-11-25
status: current
links: [mesh-need-driven-exchange]
modified: 2026-11-25
metadata:
  type: project
---

**Decision.** Members reach each other through circuit relay v2 and
DCUtR over TCP (the private network rules out QUIC). A member with
`relay = true` relays; others reserve on it and dial unreachable members
through it, upgrading to a direct connection.

**Why.** The user wanted the mesh up while away without WireGuard, which
sends all traffic through the VPS and can't pick the shortest path.

**Trade-off accepted.** The relay is a full member for now, so it holds
blocks like any other: with `copies = 2` over three machines, miny holds
everything. A relay-only node holding nothing (no swarm key, no blocks)
is a later option.
