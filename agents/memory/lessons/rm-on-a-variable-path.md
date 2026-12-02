---
name: rm-on-a-variable-path
description: "the variable could be empty"
kind: lesson
date: 2026-11-06
status: current
guard: the agent shell's safety filter; AGENTS.md, "Shell safety"
links: [a-delete-chose-39-not-13]
modified: 2026-11-06
metadata:
  type: feedback
---

**What happened.** `rm -rf "$E/repo"` was blocked by the safety filter,
and the user pointed out that the variable could have been empty.

**The rule.** No `rm` on a variable path. Throwaway runs use a fresh
`mktemp -d` under the scratchpad, which needs no removing; a removal that
is really needed spells out the absolute path.
