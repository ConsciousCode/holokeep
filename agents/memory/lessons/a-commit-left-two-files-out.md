---
name: a-commit-left-two-files-out
description: "79ade4b staged files by hand and missed two whose test code it had changed, so the pushed tree's tests didn't build, though every check had passed in the working tree; guard: before committing, `git diff --name-only` must list only files known to stay out"
kind: lesson
date: 2026-12-20
guard: "a rule, no automatic guard: `git diff --name-only` after staging lists only what's meant to stay out (the logo episode)"
links: [a-grep-committed-a-red-run]
metadata:
  type: feedback
---

Staging by path, as the tree always holds files not to commit, I listed the
files of the second change from memory. Two changed by the first (a field
renamed in test importers, `src/car/tests.rs` and `src/export.rs`) weren't
listed. The checks ran on the working tree, which had them, so all passed;
the commit didn't, so its tests didn't build. Mended in the next commit,
`711958a`, not by rewriting what was pushed.

**The rule:** after `git add`, `git diff --name-only` (changed but not staged)
must show only what's known to stay out. Anything else is part of the change.
