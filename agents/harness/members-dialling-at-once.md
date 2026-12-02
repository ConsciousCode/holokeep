---
name: members-dialling-at-once
description: "holokeep mesh race: two members dialling each other from their listening ports make one TCP connection and both noise handshakes fail; log dials before guessing at a race"
kind: lesson
date: 2026-11-28
status: current
guard: tests/mesh/run.sh copies
links: [grants-arrive-late]
modified: 2026-11-28
metadata:
  type: feedback
---

**What happened.** Members dial out from the port they listen on. So two
members dialling each other at the same moment make a single TCP
connection (a simultaneous open), where both sides think they started
the noise handshake. Both handshakes fail with "input error".

**How it showed.** The `copies` scenario failed a third of the time: its
fetch landed in the 2 s before the redial. Two wrong guesses came first.
The cause showed only once dials and their failures were logged.

**The rule.** A failed dial from the listening port is made again at
once from a fresh port, and a fetch with no one to ask waits on
connections under way (`68f99fb`). More generally: log the events before
guessing at a race.
