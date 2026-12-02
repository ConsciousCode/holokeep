---
name: state
description: "where holokeep stands now: what's built, and what's known not done yet (Amino phase two, shared-volume unmarking, superblock refresh, and more)"
kind: state
date: 2026-12-01
modified: 2026-12-01
metadata:
  type: project
---

Where things stand. Replace this page as things change; history is in
git and in the watch.

- **Amino phase one is done**: serving and announcing public claims,
  fetching as sessions, AutoNAT, delegated routing, HTTP gateways, QUIC,
  the relay client with DCUtR, and relay reservations behind a NAT.
- **Placement per volume is done** (steps 1 to 3), with structure
  copied off the default volume and superblocks.
- **Not done**:
  - Amino phase two ([[amino-phase-two]]).
  - A fetch outliving the command that started it; the user may want it
    cancelled with the command.
  - `hk block get` falling back to Amino as `cat` and `get` do.
  - A "hold no copies" setting for a relay like miny.
  - Unmarking a shared volume; refreshing superblocks on config or
    member changes; a restore attaching the volumes it names.
  - The trickles (trim, collection, audits) still walk the DAG per
    block, and the daemon peaks at 100% CPU now and then. The user would
    rather they came to dynamics that don't.
  - Placement units ([[placement-units]]).
