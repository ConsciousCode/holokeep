---
name: 2026-12-01-structure-and-superblocks
description: "placement per volume, structure copies, superblocks, this directory"
kind: episode
date: 2026-12-01
session: 6047822b-8dff-48bb-820f-2067ba544aa0
written: at the end of the session, partly from a summary made when the context ran out
links: [a-keep-that-never-arrived, thinning-raced-sightings, superblocks-collided, structure-stays-with-the-catalog, shared-volumes-marked, superblocks]
modified: 2026-12-01
metadata:
  type: project
---

**Done.** Placement per volume, steps 1 to 3 (cost per volume, counts
by volumes and nodes, `q_node` measured). The fix for a keep that never
reached a member holding its target only on a shared volume. `strip` in
the release profile. Structure copied off the default volume with its
claims, the `shared` marker on volumes (SCHEMA 13), and superblocks with
`hk volume seal` and `restore`. Then AGENTS.md split into this
directory, around the user's character page, `hale.md`.

**What surprised.** The shared-volume keep: my first diagnosis was
confidently wrong, and the real causes were two (a full node refusing
the whole push, and a signature held as plain bytes). The full mesh
suite caught a race the targeted scenario didn't, and the mutated build
first passed the scenario, so the test had to be made to hit the race
every time. Superblocks written one per volume collided on the shared
volume.

**Open.** Nothing unmarks a shared volume. Superblocks aren't refreshed
when the config or members change. A restore doesn't attach the other
volumes it names. The user's private memory directory duplicates much of
this directory.

**A note on this entry.** The first part of the session reached me only
as a summary written when the context ran out. The summary was accurate
as far as I can check, but it was written by a version of me choosing
what mattered. The transcript under `session` is the record to compare
it with.
