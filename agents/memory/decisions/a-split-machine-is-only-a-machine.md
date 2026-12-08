---
name: a-split-machine-is-only-a-machine
description: "after hk device split, node.key is no device of the user's: its certificate is retracted and what it signed re-signed by the new device key; it stays the mesh's by its /mesh/machine grant and serves what it served"
kind: decision
date: 2026-12-07
status: accepted
supersedes: []
links: [owner-device-split-opt-in, users-and-devices]
from: 2026-12-07-rotation
metadata:
  type: project
---

**Decision.** Once an account's device is split from its machine, the
machine's key (`node.key`) speaks for the user no more: the root retracts
its device certificate, and the new device key signs again what it alone
signed. Being a machine comes from the mesh's `/mesh/machine` grant;
names, the shell and served anchors stay on the machine key. Revoking the
device leaves the machine in the mesh for anyone else it hosts.

**Why.** Asked what `node.key` should become after the split, the user
chose "Only a machine (Recommended)" over keeping it a device for machine
work ("Device and machine") or deferring the split to groups.

**How to apply.** `machine::known` keeps a key whose certificate is
retracted if anchors are still served by it (revoking takes them all
away, splitting none), and `device_named` also finds `/mesh/machine`
holders by name. Older builds take a split machine for a revoked device
in `machines/`. The split needs grants. Built in 0.8.0.
