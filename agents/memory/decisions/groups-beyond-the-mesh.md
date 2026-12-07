---
name: groups-beyond-the-mesh
description: "named roles become groups: a history of grants of its own, from a first grant, outside any one mesh, so groups can span meshes; members invite and disinvite as given /group/invite and /group/disinvite (proposed, not designed in full)"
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
