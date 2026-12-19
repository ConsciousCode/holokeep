---
name: grep-q-failed-what-matched
description: "under pipefail, `cmd | grep -q x` fails though it matched if cmd has more to write after the match; grep to /dev/null stops early too; tests/mesh/run.sh has a grep of its own that reads to the end"
kind: lesson
date: 2026-12-19
status: current
links: [a-grep-committed-a-red-run, a-trailing-echo-hid-a-failure]
metadata:
  type: project
---

The mesh scenario `edits` failed once at `hk fs stat … | grep -q '^within'`, with the line
there. `grep -q` quits at its first match, and what's writing fails of the closed pipe.
With a millisecond between two lines it failed 300 times of 300. A comment in `run.sh`
knew of it at one step, and worked round it there, while 41 others were open to it.

**Guard:** `run.sh` defines `grep` to read all its pipe has. GNU grep stops early writing
to `/dev/null` as well, so `>/dev/null` in place of `-q` is no fix.

**How to apply:** a known trap worked round in one place should be closed for all of them.
