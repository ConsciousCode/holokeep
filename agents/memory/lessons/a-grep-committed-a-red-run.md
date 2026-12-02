---
name: a-grep-committed-a-red-run
description: "gate on exit codes"
kind: lesson
date: 2026-11-26
status: current
guard: AGENTS.md, "Gate on exit codes"
links: [a-trailing-echo-hid-a-failure]
modified: 2026-11-26
metadata:
  type: feedback
---

**What happened.** A `grep -E "FAIL|all passed" && git commit` chain
committed and pushed over a failing mesh run, because the grep matched
`FAIL`.

**The rule.** Gate a commit on the exit code of the checks, never on a
grep that only finds a result line.
