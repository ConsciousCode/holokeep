---
name: users-and-devices
description: "holokeep accounts: a passphrase-sealed root key certifies device keys, no root machine; private, protected and public regimes kept separate; blocks not readable across accounts by CID"
kind: decision
date: 2026-11-01
status: current
links: [what-is-public, superblocks]
modified: 2026-11-01
metadata:
  type: project
---

**Decision.** A root key certifies device (node) keys, chosen over one
shared user key so that removing a machine scales; a node key is never
taken for the user. There's no "root machine": the root is sealed with a
passphrase, kept as a block in the mesh and carried in invites, so any
node with the passphrase can invite or revoke ("three people can keep a
secret if two are dead"). There's no user until the first invite founds
a mesh.

Three regimes, kept separate: private (one user's trusted nodes),
protected (friends, who hold possibly encrypted blocks; separate meshes,
never seeing private claims), and public (Amino). Blocks aren't readable
across accounts by CID: renters of one host have nothing to do with each
other. A node in several meshes runs one daemon per mesh.

**Details.** Signatures are detached `sign` claims; revocation is a
root-signed tomb, with what the device alone signed re-signed up to
`--until`. A known gap the user accepted: an untrusted gateway relaying
trusted devices' signatures. The terminology ("repo" as the user's whole
collection versus one node's data) still needs defining.
