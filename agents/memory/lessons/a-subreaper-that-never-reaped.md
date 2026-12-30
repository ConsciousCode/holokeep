---
name: a-subreaper-that-never-reaped
description: hk shell made itself a child subreaper to see commands' grandchildren but only ever waited for its own shell, so orphans (11,354 podman conmon processes from mesh runs) piled up under it as zombies; fixed by wait_reaping in 0.23.10
metadata:
  type: lesson
---

**What happened.** `Watch::start` (src/making.rs) calls
`set_child_subreaper`, so whatever a command under `hk shell` or `hk derive
run` leaves behind is reparented to hk, to be found under it. Nothing
reaped them: `shell_here` and `derive_run` only `child.wait()`ed their own
child. Found 2026-12-30 by another Claude session chasing the user's
EMFILE errors: the `hk shell` on pts/4, where mesh runs had been started,
had 11,354 zombie `conmon` processes under it (podman double-forks).
They held PIDs, not inotify instances.

**The rule.** Taking on a subreaper's role means taking on its duty:
whoever adopts orphans must wait for them. `making::wait_reaping` waits for
any child, returning when its own ends; it's only for a process with no
other child it waits for itself, as it would take that one's status.

**Guard.** `tests/reaping.rs`, a test binary of its own (waiting for any
child would take other tests' statuses): three orphaned sleeps must be
gone once the shell's waited for; checked to fail with a plain `wait`.
