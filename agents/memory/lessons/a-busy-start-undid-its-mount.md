---
name: a-busy-start-undid-its-mount
description: "theseus's daemon exited on a busy database while opening its node, which killed its mount mid-commit, so each restart (26 and counting) undid the last one's commit and the loop never ended"
kind: lesson
date: 2026-12-10
status: current
guard: unit test a_node_starting_waits_out_another_writer (fails when the node gives up on a busy database)
modified: 2026-12-10
metadata:
  type: feedback
---

theseus dropped off the mesh. systemd restarted its daemon every ~17 s,
each round ending `Error: database: database is locked`, and the
journal showed the same anchors committed over and over (~17 times
each).

At start the mount commits what the mount before it left. One anchor
held an old Firefox profile (`places.sqlite`), a commit holding the
write lock over 10 s. Meanwhile the daemon opened its node:
`open_node` → `Node::tcp` → `reload` → `refresh_grants` →
`Catalog::set_access`, a write. It found the database busy, and since
this is before the main loop, where busy errors are caught, the error
ended the daemon. The daemon's exit killed the mount, the commit rolled
back, and the next start began it again.

Fixed in 0.8.17: `open_node_patiently` waits out another writer before
the node starts. The mount stays alive, its commit finishes, and the
loop ends.

How it was found: reading the code gave candidates, not an answer, and
a throwaway node with the lock held survived. theseus allows ptrace of
children only, so the service was stopped (with the user's leave) and
one round run under `gdb` with a breakpoint on
`rusqlite::error::error_from_sqlite_code`. Two hits named the call. Log
before you guess: [[members-dialling-at-once]].
