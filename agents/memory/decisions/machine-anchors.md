---
name: machine-anchors
description: "a machine serving its shell keeps a machine anchor derived from its device key, naming its shell anchor (also derived); machines/ is a mount view, not protocol; hk shell <name> resolves machines/<name>/shell"
kind: decision
date: 2026-12-04
status: accepted
links: [shell-served-by-the-node, fewer-moving-parts, what-is-public]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** How `hk shell theseus` works:

- **Built on machine anchors, not a reverse lookup.** "Find the anchor
  node X serves as `shell`" was refused: the user said it "sounds like it
  leaves out a new kind of operation, and one with unclear semantics if
  there's ever multiple anchors mounted for the shell. Maybe that should
  be built on 3?" So each machine serving its shell keeps one machine
  anchor, a directory with `shell` → a mount point of its shell anchor.
  Both are derived from the device key (as the root anchor is from the
  user's), so there's one of each and no claim says which.
- **`machines/` is presentation, not protocol.** The user: "machines/
  doesn't have to be a magic root directory like cid/ and anchors/ but
  I'm not sure about it as part of the protocol's resolution. .well-known
  maybe?" Chosen: protocol stays `cid/`, `anchors/` and the derivation;
  `machines/<name>` is a view of the mount and of soup paths (`hk fs`,
  `hk shell`), like `/proc`. Names are device names; shared or unfit ones
  go by peer ID. Nodes don't write entries into the user's root anchor,
  which would race the user's own edits.
- **Name `shell`**, not `sh` (one program) or `tty` (a device; commands
  run with no terminal).

Also from this turn: a repo is made closed (mode 700), and a file's mode
only matters if no directory above it is closed (`src/private.rs`),
after the user's `chmod -R 600 ~/.holokeep` took every directory's
search bit and the node restarted 196 times. Errors across the relay
got their own numbers so `hk shell` names the machine and the reason.

Left: reaching another user's machines by name (as a guest); taking the
shell entry away when `shell = true` goes; more entries (tunnels).
