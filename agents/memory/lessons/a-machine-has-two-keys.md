---
name: a-machine-has-two-keys
description: "Pins (0.19.0) were honored only by the account's signing key, but `--on <hostname>` names the node's key; on machines whose account signs with its own key (ender, mesh's one) a pin by name was held nowhere, and the mesh passed because two has one key for both"
kind: lesson
date: 2026-12-22
links: [pins-are-keeps-on-machines, standing-jobs-stand-in-the-soup, users-and-devices]
metadata:
  type: project
---

A machine can go by two keys: its node's (the peer ID, "this machine" in `hk
device list`, named by its hostname) and the key its account signs with
("this node", `<login>@<hostname>`), split apart on a machine set up first or
by `hk device split`. ender is so. 0.19.0's pins took "this machine" to be
`catalog.signer()`, but `--on ender` resolves to the node's key: the pin was
signed, listed, and never held. The `pinned` mesh scenario pinned on two,
whose two keys are one, so it passed. Found writing jobs placed by pins, when
`--on one` was refused outright: `machine::known` drops a split-off key that
serves nothing.

Fixed in 0.20.0: `Catalog::set_machine` (the node, the job thread and the CLI
set it from the node key), `Catalog::mine` (node's key, then the account's),
pins and trim honor either; rendezvous ranks by the node's key, as other nodes
know a machine by; `--on` resolves through `device_named`, which knows split
machines from the mesh's grants.

**Guards:** unit test
`a_pin_naming_this_machine_s_node_is_this_machine_s_though_its_account_signs_with_another_key`;
mesh scenario `standing` always ends pinned on `one`, the split machine.
**General:** a mesh node in tests whose keys are one hides every bug of the
split kind; test on `one` when it matters.
