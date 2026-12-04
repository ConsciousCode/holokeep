---
name: shell-served-by-the-node
description: "the machine's shell is a [[serve]] service the node serves itself (shell = true), and who may open one is whoever may write its anchor, as the uid they map to, never nobody"
kind: decision
date: 2026-12-04
status: accepted
links: [users-map-to-local-uids, no-silent-privilege, fewer-moving-parts]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** Servers' slice 4, the shell:

- **Where it runs**: inside the node, as `[[serve]] name = "shell"`,
  `shell = true` in place of a socket, served on the repo's
  `shell.sock`. The user picked "Inside the node" over a separate
  `hk shell serve` process: one daemon to keep running, and grants,
  relaying and the uid mapping stay as they are.
- **Who may open one**: whoever may write its anchor, as for any served
  anchor. The owner's own machines always may; other users need a grant
  to write it. That's per user, not per device. The user picked "Grants
  on the shell anchor" over adding `shell = true` to `[[user]]` entries.
- **As whom**: the attach's `n_uname`, the uid from
  [[users-map-to-local-uids]]. Nobody, or a uid that isn't a host user,
  gets no shell. A non-root node gives shells only as itself.
- **The shape**: Plan 9 `/net` clone files (`clone`, `n/ctl`, `n/data`,
  `n/status`), all `QTTMP`. A read of `data` waits at most 5 s, then
  answers `EAGAIN`, so the mount's and the mesh's timeouts never cut in.

**How to apply.** Don't let the shell decide who someone is from
anything but the attach the node rewrote. Don't add a second place to say
yes to a shell without asking: the anchor's grants are that place.
