---
name: an-unlink-took-the-write-lock-twice
description: "0.22.10's untag on rm under tags/ took the mount's write lock, which the FUSE unlink handler already held, so the thread waited on itself forever and rm hung in D state; tests calling Soup methods directly skip the handlers' locks; guard removing_a_file_under_a_tag_untags_it now holds the lock as the handler does"
kind: lesson
date: 2026-12-25
links: [union-views-worked-out-whole]
metadata:
  type: project
---

On 2026-12-25, minutes after installing 0.22.10, the user's
`rm ~/soup/tags/unreviewed/Alien.md` hung in uninterruptible sleep, and
`ls ~/soup` took 38 s. The mount's threads showed one FUSE thread waiting
on a futex and nothing else busy. The FUSE `unlink` handler in `mount.rs`
takes `writing()` before calling `Soup::unlink`; the new `untag_named`
took it again, and `std::sync::Mutex` isn't reentrant. Its unit test
passed because it called `soup.unlink` directly, with no lock held.

Which `Soup` methods expect the caller to hold the write lock isn't
written down anywhere but in each FUSE handler. `set_xattr` takes it
itself, and its handler doesn't, so copying it into a method reached
through `unlink` looked right and wasn't. Before taking `writing()` in a
method, look at the handler that calls it.

Guard: `removing_a_file_under_a_tag_untags_it` now unlinks from a thread
holding `writing()`, as the handler does, and fails after 10 s (it doesn't
hang the suite) if the lock's taken twice. Checked red with the second lock
put back. Fixed in 0.22.11. Ptrace is off for other processes here
(`ptrace_scope` 1), so `/proc/<pid>/task/*/wchan` was what showed it.

For next time: the user set `kernel.perf_event_paranoid=1` (2026-12-25, not
made permanent, so it may be back to the default after a restart: check
`/proc/sys/kernel/perf_event_paranoid`). At 1 or below, `perf record -g -p
<pid>` samples ender's own `hk` processes without root, which shows where
CPU goes (a spin, a slow query). It samples only what's running, so a
thread asleep on a lock, as here, still shows only in `wchan`.
