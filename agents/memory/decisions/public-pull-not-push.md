---
name: public-pull-not-push
description: "the mesh pushes, Amino pulls; credit, `cooperative`, leases"
kind: decision
date: 2026-11-28
status: current
links: [what-is-public, local-value-and-uses]
modified: 2026-11-28
metadata:
  type: project
---

**Decision.** The private mesh pushes (durability is intent: "I never
want to lose this"); Amino pulls (peers ask). Amino demand is counted
where it's served and never shared across the mesh: popular at miny says
nothing about theseus. It spreads only by pulling.

**Why.** Network health is a civic duty; any one block's scarcity isn't
(the categorical imperative: if it's worth keeping, someone keeps it),
except what the user wants for themselves. So there's no term for a
block's scarcity on Amino, and no asking who provides it.

**Details.**
- *Credit* (the user's word, as *value* is for copies) is what a peer is
  worth when it asks: a Beta posterior in bytes given against taken
  (`net/credit.rs`), whose prior is `cooperative`.
- `cooperative` (the user's name; "neighborly" was internal jargon) is
  the share of `capacity` given to the public, taken out of it, not on
  top (built 2026-11-29). The node's own copies cost `(S − P)/(C − S)`;
  the public's `P/(B − P)`.
- A *lease* (the user's idea) holds what's asked for from collection: set
  to `now + credit × ttl` if later, never added to, so a burst or a crowd
  of made-up peers buys no more than one ask. Leases and trim's `public`
  mark are columns in `uses`.
