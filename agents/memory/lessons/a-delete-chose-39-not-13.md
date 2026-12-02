---
name: a-delete-chose-39-not-13
description: "never delete in the same command as the selection"
kind: lesson
date: 2026-11-06
status: current
guard: AGENTS.md, "Shell safety"
links: [rm-on-a-variable-path]
modified: 2026-11-06
metadata:
  type: feedback
---

**What happened.** `find /tmp … -exec test -f '{}/mount.log' \; -exec rm
-rf '{}' +` ran the user's own `~/bin/test`, not the shell builtin. That
`test` always exited 0, so the command deleted 39 of the user's
`/tmp/tmp.*` directories when 13 were meant.

**How it showed.** A printed count said 39, but in the same command as
the delete, so too late.

**The rule.** Never put a delete in the same command as the selection
that picks its targets. List first, compare the count with what's
expected, then delete literal paths in a separate command. Use absolute
paths for utilities in `find -exec` and `xargs`. Better still, have
tools clean up after themselves (a `trap`).
