---
name: perf-on-request
description: "The user sets kernel.perf_event_paranoid=1 on miny (or ender) whenever asked, for profiling the node; it resets on reboot, so ask plainly instead of building around it"
metadata:
  node_type: memory
  type: feedback
  originSessionId: e192368d-009a-485e-9ebe-700e9948933c
  modified: 2027-01-01T23:32:15.291Z
---

To profile a running node, ask the user to run `sudo sysctl kernel.perf_event_paranoid=1` on the machine; then `perf record -p <pid>` as the user works (release builds keep symbols, `strip = "none"`). It isn't permanent, so it's usually back at 4.

**Why:** 2027-01-01, asked again, they said: "I've done this a number of times now in previous sessions, it's just not saved as a permanent setting." Debug builds and timing rounds were a slower route to the same answer.

**How to apply:** when timing logs narrow a slow spot to code that looks cheap, ask for the sysctl straight away, without a long case for it. Check `/proc/sys/kernel/perf_event_paranoid` first; it may still be set. Keep it to profiling; it's still their sudo ([[no-silent-privilege]]).
