---
name: grant-evidence-compared-with-itself
description: "refresh_grants worked out the evidence before and after from the same database, so a certificate or tomb arriving with no grant changing was never told to members; the node remembers the evidence now; guard the mesh scenario split"
kind: lesson
date: 2026-12-07
status: current
guard: tests/mesh/run.sh `scenario_split`, waiting for one to hear two split
links: [grants-arrive-late, a-split-machine-is-only-a-machine]
from: 2026-12-07-rotation
metadata:
  type: feedback
---

**What happened.** `hk device split` on two certified a new device key
and retracted the machine key's certificate, then told the daemon to
reload. One never heard, until two's node restarted and asked afresh on
connecting. `refresh_grants` decided whether there was news by comparing
the grant evidence (certificates, tombs, signs) before and after working
the grants out again, but read both from the database, which already held
the new claims. Before always equalled after. Revoking never showed it,
as it always gives a grant too (taking `/mesh/machine` away).

**Guard.** The node keeps the evidence as last worked out (`evidence` in
`Node`), and the mesh scenario `split` waits for one to hear; it failed
in 60 s without the fix and passes in 5 s with it.

**Lesson.** A "did it change" check needs its "before" kept from last
time, not read again now.
