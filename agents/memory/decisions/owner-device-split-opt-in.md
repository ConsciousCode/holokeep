---
name: owner-device-split-opt-in
description: "devices apart from machines: new meshes give the owner a device key of their own from the start; an existing machine keeps node.key as the owner's device until an opt-in command, with the passphrase, certifies a fresh one"
kind: decision
date: 2026-12-07
status: accepted
supersedes: []
links: [users-and-devices]
from: 2026-12-07-rotation
metadata:
  type: project
---

**Decision.** Separating the owner's device from the machine (`node.key`
naming only the machine) is opt-in for repos that exist: they keep
signing with `node.key` as the owner's device until a command (working
name `hk device split`), with the passphrase, certifies a fresh device
key in `accounts/` and signs with it from then on. New meshes split from
the start. Old builds keep interoperating.

**Why.** The user chose "Opt-in command" over certifying a new key as a
side effect of the next invite, or skipping it.

**How to apply.** Built in 0.8.0 (`hk device split`; see
[[a-split-machine-is-only-a-machine]]). Came after user utilities, which the user moved ahead
of devices and groups on 2026-12-07.
