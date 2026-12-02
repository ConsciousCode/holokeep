---
name: anchors
description: "empty identities with claims hung on them"
kind: decision
date: 2026-10-31
status: current
links: [history-is-a-reference]
modified: 2026-10-31
metadata:
  type: project
---

**Decision.** Anchors (the user's concept) are empty identities (even
identity CIDs of UUIDs) with claims hung on them, like Perkeep's
permanodes. They're general-purpose: mounts of files kept in place,
9P-like services, bookkeeping. Never derive an anchor from (volume,
path). Files kept in place are mounts on anchors, and keeps target the
anchor. Paths over inodes. Anchors are shared across the mesh; where one
is mounted is local, and any device may set anchors under the user's
authority.
