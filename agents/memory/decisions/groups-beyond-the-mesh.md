---
name: groups-beyond-the-mesh
description: "named roles become groups: a history of grants of its own, from a first grant, held by no one key, outside any one mesh; members invite and disinvite as given /group/invite and /group/disinvite; across meshes, sealed anchors whose readers and writers the group decides (proposed, deferred some months)"
kind: decision
date: 2026-12-07
status: proposed
supersedes: []
links: [fewer-moving-parts]
from: 2026-12-07-rotation
metadata:
  type: project
---

**Decision (direction, not yet a design).** Named roles aren't per-user
names, nor one mesh's namespace: a **group** is a chain of custody of its
own, like certificates, so it can span meshes when family members each
have their own. Whoever starts one (say "family") gives commands such as
`/group/invite`, letting members invite others, and `/group/disinvite`,
letting them remove them.

**Why.** The user, asked whether roles should be per-user or mesh-wide:
"I'm partial to mesh-wide or perhaps even outside the mesh as a kind of
chain of custody/certificates. I start family, grant eg /group/invite to
allow members to invite others, or /group/disinvite to remove them. I'm
thinking larger than just a mesh because I could see this becoming
inter-mesh if family members have their own meshes".

**How to apply.** A group fits the grants machinery as a history of its
own: identified by its first grant, as a mesh is, which `grants::State`
already tells apart from a mesh's ("grants of another history, after
another first grant"), worked out the same way wherever its claims
travel. A mesh's grants and shares of views would then target a group by
that first grant's CID. Open: how a group's claims reach meshes its
members aren't in, and how members are named across meshes (users, by
their first events, are already names any mesh can check). The user
moved user utilities ahead of it, while it's worked out.

**2026-12-08: no root key, and deferred.** Offered a group root key
certifying members, the user said no: "A root key for a group requires
that someone holds it, which brings it back to the single ownership
model. Chain of custody would be more like, a user starts a group and the
group is a hash chain with extra validation, mutations can only be
applied by signatures of keys listed in the group with add/remove
privileges." Their model is "a bit like what I think VLAD does, just less
generalized - pre-determined rules for deterministic mutation". That is
the grant history above: the founder's key is only the first grant, and
concurrent mutations need the same deterministic merge grants have.

Across meshes, the user sees encryption as "acting as a friend for
someone else, just now we need to encrypt multiple times", a special case
of the protected mesh. Most of that is built: sealed anchors, keyrings of
readers, writers, friends holding them, doors. What a group would change
is who decides the keyring and the writers, today the anchor's single
owner key `K`; and who takes writers' heads in, today the owner's node.
Each member's own mesh holds its plaintext; no one shared mesh must.

The motivating case is a family photo gallery. The user doesn't expect
to use it for some months and wasn't sure it's worth committing to yet,
so it waits.
