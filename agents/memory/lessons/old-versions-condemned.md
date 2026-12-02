---
name: old-versions-condemned
description: "collection took 73 of 82 values"
kind: lesson
date: 2026-11-06
status: current
guard: src/store/tests.rs history_is_kept_till_its_forgotten
links: [history-is-a-reference]
modified: 2026-11-06
metadata:
  type: feedback
---

**What happened.** Collection treated an anchor's old versions as
unreferenced. On the user's real repo it condemned 73 of 82 values.

**The rule.** History is a reference: see [[history-is-a-reference]].
