---
name: amino-phase-two
description: "proposed: relaying others' wants"
kind: decision
date: 2026-11-24
status: proposed
links: [what-is-public]
modified: 2026-11-24
metadata:
  type: project
---

**Proposal.** Experimental, to be designed in the wiki first: relaying
others' wants (fetching what a peer wants and we lack, caching it), which
hides one's own wants among them. Gated by the Bitswap ledger, a cache
quota and a denylist (badbits, IPIP-383). Relayed fetches are announced
only after 24 h ± jitter, while cached.

**Why.** The user's long-term aim: users of content indirectly fund its
hosting (like Swarm's SWAP), so ads matter less.
