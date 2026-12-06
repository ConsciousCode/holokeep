---
name: state
description: "where holokeep stands now: what's built, and what's known not done yet (Amino phase two, shared-volume unmarking, superblock refresh, and more)"
kind: state
date: 2026-12-01
modified: 2026-12-05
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
- **Logo drafts** in `static/logo/` (2026-12-03), uncommitted until the
  user picks.
- **Not done**:
  - Amino phase two ([[amino-phase-two]]).
  - A fetch outliving the command that started it; the user may want it
    cancelled with the command.
  - `hk block get` falling back to Amino as `cat` and `get` do.
  - A "hold no copies" setting for a relay like miny.
  - Unmarking a shared volume; refreshing superblocks on config or
    member changes; a restore attaching the volumes it names.
  - Trim, collection and audits no longer walk the DAG per block:
    what's held, for whom, and copies wanted are lookups (SCHEMA 16).
    Ender's daemon was under 10% CPU since 2026-12-02, before that. The user's direction is refcounts instead
    ([[refcounts-over-dag-walks]]), and audits and trims by local
    events ([[balance-by-local-events]]): suspects (SCHEMA 14), no walk
    while no keep states a count, a walk from the least used up by an
    indexed rank (SCHEMA 15), and audit and trim as one trickle over
    that walk, and new sightings queued for trim, are done.
    [[anchors-are-the-keeps]], accepted: phase 1 (anchors held till
    tombed, `hk anchor rm`) and phase 2 (what each holder holds kept as
    rows, `kept_reach`/`kept_edges`, SCHEMA 16) and phase 3 (the docs
    and help say anchors hold, keeps are the fixed form) done; keep
    frontiers (`beyond`, `--shallow`) removed, SCHEMA 17. `shared_with_acting` and
    `reached_by_guest` still walk up the DAG.
  - `a_new_repo_keeps_half_the_room_on_its_filesystem_as_its_config_says`
    failed once (2026-12-02) and passed on rerun: a trespasser to hunt,
    not weather. The user: "over a MB wouldn't be a rounding error would
    it?" Its slack is 1 MiB on *half* the room, so the disk moved by
    over 2 MiB between the test's `free_space` and the catalog's
    `measure`, a window of a few queries. Parallel tests alone seem too
    small for that; suspects are the repo's own database and WAL (not
    counted in `stored`, which sums block sizes) and other writers on
    the disk (the user's daemon). Which of its two asserts failed, and
    the numbers, weren't kept: next time, loop it alone and under the
    full suite and log free, stored and capacity at each step.
  - The mesh scenario `lost` flakes at "one's node to report it", on
    0.4.1 too (2026-12-05: failed run 1 of the suite up to `lost` on the
    old build, as on 0.5.0, about half the full runs). Seen in kept
    containers: two and three (from `copies`, both at the default
    `--copy-loss`) hold `too`, the in-place block one keeps with
    `--copies 1` at `--copy-loss 0.000000001`, so one trims its own (14
    B) and the scan finds nothing lost. Either members shouldn't take a
    copy a `--copies 1` keep doesn't want, or the step's premise needs
    every member's copy-loss. Hunt it next.
  - `hk node version` says whether the node and mounts run this build
    (2026-12-03): use it before assuming a restart took.
  - Who a mesh user is on each machine ([[users-map-to-local-uids]],
    2026-12-03): account, then `[[user]]` in config, else nobody;
    `hk account as`; served anchors' attaches carry the uid.
  - The machine's shell ([[shell-served-by-the-node]], 2026-12-04):
    `[[serve]] shell = true`, served by the node; `hk shell <machine |
    anchor | path> [command]`, the machine's shell found through its
    machine anchor ([[machine-anchors]]), shown in the mount's
    `machines/`. Refusals name the machine and the reason. Repos are made
    700; a file's mode only matters if nothing above it is closed
    (`src/private.rs`). A device gets a shell only once the user's root
    key gives it `/serve/shell` (`hk device grant`, `invite --grant`;
    [[serve-grants-by-root]], 0.3.0); refused with EPERM till then.
    Tunnels to a machine's own ports (`tunnel = true`, `hk tunnel`,
    `/serve/tunnel`, 0.3.2), served by the shell's server. A member from
    before grants takes up its user's; revoking a device takes its
    /mesh/machine (0.3.1). Not yet: PAM sessions, guests' machines by
    name, tunnels to other hosts, taking back what a revoked device knew
    (swarm key, read keys, root key). Revoking reaches every mesh of the
    account, the anchors the device served, `machines/`, hosts and open
    sessions (0.3.3, [[judged-once-at-connect]]).
    `hk device passphrase` seals the root and vault again and retires
    the old seals (0.3.4). `hk device recovery` commits the root, once,
    to the next key, sealed under a recovery code (0.4.0, SCHEMA 18, a
    `next` claim), by the next key's hidden name (sha2-256, 0.4.1). A
    user is named by their first event, a `user` claim (0.5.0, SCHEMA
    19, [[user-named-by-inception]]): new users from the first invite,
    which prints the code; older ones by `hk device recovery`, once,
    each machine taking the name up as it hears. Root keys stand for
    their user, so nothing moved. The user ran `hk device recovery` on
    ender on 2026-12-05. Next: rotation.
    The mount takes hard links (0.5.1, [[hard-links-are-second-names]]):
    a second name in the same anchor, by block or copy, writes not
    shared. Anything moves between anchors as a rename (0.5.2 mount
    points, 0.5.3 the rest), where `mv` used to copy the tree and empty
    any anchor mounted in it; overlay marks hold their blocks from
    collection till committed. A hard link to a file anchor is a mount
    point (0.5.4). Next, by the user's word: bug catching, then back up
    to user utilities. First bug: the mount never tells the kernel of a
    change made outside it (no fuser notifier), so for up to a second
    (`TTL`) the kernel keeps the old inode. Writing to a file just made
    an anchor by `hk fs anchor` fails with EINVAL (the old path is a
    mount point symlink now); the `edits` step sleeps 2 s around it.
    Second: `hk fs` sees only what's committed, and an anchor written
    to often is committed only every 5, 30, then 120 s, so `hk fs
    anchor` on a file just written can fail for two minutes.
    Amino keeps its peers
    and joins by bootstrap peers only while too few were kept
    ([[bootstrap-peers-to-join-only]], 0.4.1).
    DIDs, ACL inheritance and global permissions wait on what shells and
    shared anchors show is wanted.
  - `hk account ls` lists a repo's accounts (2026-12-03). Ender's
    "second user", uid 2147484648, is the owner's own vault
    (`0x8000_0000 | 1000`, made 2026-11-21, as every daemon's
    `keep_published` opens it): no keeps, nothing signed, so nothing
    protected yet. The "live keep" said of it before was an
    inference from `visible_to_others`'s cost, never checked.
  - Placement units ([[placement-units]]).
