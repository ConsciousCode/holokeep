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
  - Trim, collection and audits still walk the DAG per block where a
    keep states a count or another user's keep counts
    (`copies_wanted`, `visible_to_others`); ender's daemon is under 10%
    CPU since 2026-12-02. The user's direction is refcounts instead
    ([[refcounts-over-dag-walks]]), and audits and trims by local
    events ([[balance-by-local-events]]): suspects (SCHEMA 14), no walk
    while no keep states a count, a walk from the least used up by an
    indexed rank (SCHEMA 15), and audit and trim as one trickle over
    that walk, and new sightings queued for trim, are done.
    [[anchors-are-the-keeps]], accepted: phase 1 (anchors held till
    tombed, `hk anchor rm`) done; phase 2, membership per holder with
    copies stopping at holders, next.
  - `a_new_repo_keeps_half_the_room_on_its_filesystem_as_its_config_says`
    measures the real disk, and failed once when parallel tests wrote
    over a megabyte between its measurements.
  - No commands for users: ender has a second (uid 2147484648) the user
    doesn't remember making; to add once the trim work's done.
  - Placement units ([[placement-units]]).
