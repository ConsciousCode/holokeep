---
name: judged-once-at-connect
description: "what a member says it hosts was judged when it said so and again only when grants changed, so a device revoked while connected kept acting for its user and its sessions ran on"
kind: lesson
date: 2026-12-05
status: current
guard: "node test a_revoked_device_still_connected_loses_its_sessions; store test a_revoked_machine_serves_nothing_and_goes_by_no_name; mesh scenario revoke"
links: [grants-arrive-late, serve-grants-by-root, users-and-devices]
from: 2026-12-01-trim-scans
metadata:
  type: feedback
---

**What happened.** The audit of revocation (2026-12-05) found three
things revoking didn't reach. A member's list of the users a peer hosts
was judged when the peer said it, and again only when grants changed. But
revoking changes certificates, not grants, so a device revoked while
still connected kept acting for its user. Each served session was judged
only at its attach, so an open shell ran on. And a revoked machine still
served anchors and was listed in `machines/`, since revoking signs again
what the device said, its serve claims too. Clients were already judged
on every tick; hosts weren't.

**The rule.** Anything judged about a peer once (at connect, at attach)
must be judged again whenever what it rests on can change. Grants and
certificates change separately: re-judging on one isn't re-judging on
the other ([[grants-arrive-late]] was the grants half).

**In tests.** Node tests give each node a signing key apart from its peer
key (`shared_by`): revoke `node.catalog().signer()`, not `key_of(node)`,
or the revoke reaches nothing and the test fails for the wrong reason.
