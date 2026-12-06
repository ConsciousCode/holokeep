---
name: scenarios-run-by-name-hid-their-order
description: "mesh scenarios added and run by name broke later ones through the state they leave; run the whole suite when a change adds or changes scenario steps"
kind: lesson
date: 2026-12-05
status: current
guard: the whole `tests/mesh/run.sh`, before committing a change to the scenarios
links: [a-trailing-echo-hid-a-failure]
metadata:
  type: feedback
---

**What happened.** On 2026-12-05 the whole mesh suite, in order, failed
three times on bugs in the tests themselves, none from that day's change:
`shell` reached two by a name `names` takes away; `accounts` expected
one in `main` alone after `revoke` put it in `work` too; `accounts` and
`superblock` both made a machine called `keeper`, a container name
clash. Each step was added on 12-03 or 12-04 and run by name, with the
scenarios it was about but not those after it. The whole suite in order
hadn't passed since 12-03.

**Why it hid.** AGENTS.md has a change name the scenarios it touches,
with what they build on. That covers what a scenario reads, not what it
leaves for the ones after.

**The guard.** Run the whole suite before committing a change that adds
or changes scenario steps, or that changes who a user or machine is.
Fixed in 0.5.0: two names itself again in `shell`, the `main` check
allows other meshes, and `accounts` calls its machine `vaulter`
(`friend` was taken too, by `visitor`: grep `machine <name>` first).

**Again in 0.5.3.** New hard-link and move steps in `edits` wrote to
`/soup/wiki` often enough that its commits were throttled to every 30 s
("written to often"), and `fork_merge`, three scenarios on, then missed
its 60 s wait for both sides to agree. Running `write_read edits` by
name passed; the whole suite caught it. New steps now write to anchors
of their own (`/soup/links`, `/soup/shelf`): a scenario's writes leave
a commit rate behind as well as names.
