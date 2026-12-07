---
name: a-wait-read-its-answer-once
description: "fork_merge's flake: a mesh wait compared against $(sh_on two …) left unescaped in its arguments, which the shell runs once, so a value read in a sub-second window was compared against forever"
kind: lesson
date: 2026-12-06
status: current
guard: tests/mesh/run.sh `same_content`, reading both sides each time `wait_for` asks
links: [members-dialling-at-once, a-keep-that-never-arrived]
metadata:
  type: feedback
---

**What happened.** `fork_merge` failed about one run in eleven: "waited
60s for one and two to agree what it says", with both agreeing when
looked at. Two guesses (a gone mark shadowed under a work directory, then
commit pacing) were wrong. A timestamped trace in the mount's reconcile
showed both machines merging at once and letting go of their work
directories within a second. The wait was
`wait_for … sh_on one "test \"\$(cat page.md)\" = \"$(sh_on two 'cat page.md')\""`:
the unescaped `$(sh_on two …)` ran once, as `wait_for` was called, so a
read of two's own text in that second was compared against for 60 s.

**Guard.** `same_content one two <path>` reads both each try. Any
`$(…)` in a `wait_for`'s arguments is read once: fine for a node ID,
wrong for what's being waited on.

**Worth keeping.** Log before guessing held again: the trace, not the
guesses, found it.
