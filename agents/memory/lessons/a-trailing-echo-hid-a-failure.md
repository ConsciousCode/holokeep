---
name: a-trailing-echo-hid-a-failure
description: "run the mesh suite bare"
kind: lesson
date: 2026-11-30
status: current
guard: AGENTS.md, the mesh suite runs bare in the background
links: [a-grep-committed-a-red-run]
modified: 2026-11-30
metadata:
  type: feedback
---

**What happened.** The mesh suite ran in the background as
`run.sh > log; echo "exit $?" >> log`. The task's notification reported
the echo's exit code, 0, while the suite had failed (`shared_volume`).
The red run was committed and pushed; the log's own `exit 1` went
unread.

**The rule.** Run the suite bare (`run.sh > log 2>&1`), so the
notification's exit code is the suite's, and check that the log ends in
"all passed" before committing.
