---
name: miny-is-fair-game
description: "the user lets sessions ssh into miny (consciouscode.cloud) to diagnose: it isn't load-bearing"
metadata:
  node_type: memory
  type: feedback
  originSessionId: b6ebcb71-b473-4354-9509-33398b151b0d
  modified: 2026-12-10T08:36:37.233Z
---

Sessions may ssh into miny (`ssh consciouscode.cloud`) to look at things
for themselves (perf samples, logs, read-only probes) without asking
each time. The user, 2026-12-10: "ftr you can probably ssh in, miny is
not load bearing in the least".

**Why:** asking the user to run and paste each diagnostic round-trips
slowly; miny holds nothing that only it has.

**How to apply:** read and diagnose freely on miny. Changing its config,
restarting it or installing on it is still a change to a machine, so say
what you'll do first. Theseus isn't covered: ask there. Bubby is, to look at
(2026-12-16): it's the user's machine, though Ezra has root and runs it:
"ssh should work and should be fine until he complains". `ssh ezra@bubby`,
its hk in `~/.local/bin`. It
has no `sqlite3` and one core; `perf` works for the user's own processes.
See [[state]].
