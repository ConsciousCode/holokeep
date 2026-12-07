---
name: friends-hold-vaults-opaquely
description: "a friend holding a vault keeps its blocks as opaque blobs till the vault lets them go and audits none; the owner's machines see to copies and fetch what's written at the friend's door; and what nothing keeps isn't audited, `hk add --copies` keeping what's added at its count from the start"
kind: decision
date: 2026-12-06
status: accepted
supersedes: []
links: [copies-are-a-balance, what-is-public, fewer-moving-parts]
from: 2026-12-06-modes
metadata:
  type: project
---

**Decision.** Three parts, in 0.6.1 and 0.6.2:

- `hk add --copies N` keeps what's added at N copies as it's added (0.6.1).
- What nothing keeps (no keep counting for any account, `kept_under`)
  isn't audited: it's a cache, worth no copies (0.6.2).
- A node holding a friend's vault (its mesh marked protected, which only
  the holder's side is) audits nothing. The owner's vault-mesh node, each
  tend, fetches what a counting writer's head names and isn't there yet,
  a sealed level at a time (`cap::wanted`, `Node::fetch_written`) (0.6.2).

**Why.** The user: "we should add a --copies option to `hk add` so
there's no reasonable scenario where someone adds a block with no keep
expecting to add it later, then we can leave them out of audits". An
unkept block weighed by the mesh's 2 copies was the `lost` flake.

Skipping unkept blocks broke one real path: writes at a friend's door
were kept under the friend's own key, which the vault never certified, so
counted for no one, and reached the owner only because audits pushed
unkept blocks. Offered certifying the friend's key or a direct push, the
user leaned to certifying, "but I also wonder to what extent we should
even audit a friend's vault. Maybe it should just be a collection of
opaque blobs that we keep until they tell us to drop them". Chosen, as
"Do that".

**How to apply.** A friend's node never moves vault blocks on its own: it
holds, answers and serves. Anything that needs vault blocks somewhere
else is the owner's machines' to fetch or send. What the owner fetches is
only what a set that counts names, so a holder can't make it fetch
anything else.
