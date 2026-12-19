---
name: a-script-checked-only-by-compiling
description: "tag-backfill.py was handed to the user unable to run (found 2026-12-18): `main` had a local variable of the same name as a function it called, so Python raised UnboundLocalError at the first call; compiling doesn't find that"
kind: lesson
date: 2026-12-19
links: [a-trailing-echo-hid-a-failure]
metadata:
  type: project
---

`main` called `sniffed(has)`, a function of the script, and further down had
`for sniffed in as_completed(…)`. A name set anywhere in a Python function is
local to all of it, so the call failed before it did anything. The user: "I had
to rename it to run because python read `sniffed` as an unbound local variable
instead of a function."

**Why it got out:** it was changed after it was last run, and then only compiled.

**Guard:** none yet. Run a script for the user on a small folder after its last
change, not before it.
