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
    block: `copies_wanted` is 4.4 s of each 512-block trim batch on
    ender, on the daemon's one loop. The per-key table scans that kept
    ender at 40–100% are gone (2026-12-01). The user's direction is
    refcounts instead ([[refcounts-over-dag-walks]]), and audits and
    trims by local events ([[balance-by-local-events]]): step 1, suspects
    fed by members leaving and sightings ageing, is done (SCHEMA 14);
    step 2's shortcut (no walk while no keep states a count) is done,
    its stored values and step 3 aren't.
  - Placement units ([[placement-units]]).
