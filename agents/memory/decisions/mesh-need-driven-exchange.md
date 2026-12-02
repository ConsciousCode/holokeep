---
name: mesh-need-driven-exchange
description: "pnet + daemon, adverts, wants, pushes, rendezvous"
kind: decision
date: 2026-10-31
status: current
links: [collection, mesh-relays, users-and-devices]
modified: 2026-10-31
metadata:
  type: project
---

**Decision.** The mesh is libp2p with a private network key (pnet, so
TCP only), and a daemon (`hk node run`) owns the network. The CLI opens
SQLite directly and asks the daemon over a Unix socket. The catalog
isn't `Send`, so one actor thread owns it.

Exchange between nodes is need-driven:
1. Holders tell peers about blocks they believe under-replicated; peers
   answer "have" with volume labels and risks.
2. Readers send wants for missing blocks.
3. Writers push structure and claims to holders of what they link to
   (backreferences put near their targets).

Beliefs about others' copies live in a `sightings` table, apart from
`blocks`, expiring by the local clock. Rendezvous hashing picks who
holds what, and which holder pushes; a refusal falls to the next in the
ranking. `catch_up` cursors are for shared volumes only: nodes never
mirror each other's placement index.

**Why.** The user's earlier "nodes agree and volunteer" scheme risked
too few or too many copies. Explicit, deterministic targets fix the
coordination, and the user liked that it's deterministic yet
distributed.

**Details.** Adverts go straight to every connected member over
request-response, not gossipsub (which the user first asked for), since
every member answers anyway. Raise gossipsub again if the mesh stops
being fully connected. Startup work must never block the daemon's launch.
