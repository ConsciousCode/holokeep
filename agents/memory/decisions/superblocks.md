---
name: superblocks
description: "sealed node key, root, config per node per volume; restore"
kind: decision
date: 2026-12-01
status: current
links: [users-and-devices, superblocks-collided]
from: 2026-12-01-structure-and-superblocks
modified: 2026-12-01
metadata:
  type: project
---

**Decision.** Each volume holds a superblock per node that writes to it
(`src/superblock.rs`, at `.superblocks/<peer ID>`, or
`<file>.superblocks/` beside a database volume). It holds the node key
and swarm key sealed with the passphrase (the user's choice), the sealed
root, the config, the node's volumes and the mesh's members. Sealing
needs the passphrase, which the daemon never has, so `hk volume add`
writes one when it's at hand and `hk volume seal` otherwise.

`hk volume restore` makes a fresh node certified by the root (the user's
choice, so two restores can't be one node), or comes back as the old
node with `--same-node`.

**Considered.** The user's idea of a key per superblock, signed by the
node's key. Against it: only the root's `device` claims make a key count,
and the sealed root alone already restores a node. Volume keys would
earn a place if a volume ever signed for itself.

**Not done.** Refreshing superblocks when the config or members change
(only on `seal`), and attaching the other volumes a restore names.
