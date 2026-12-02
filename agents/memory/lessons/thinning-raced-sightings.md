---
name: thinning-raced-sightings
description: "make the test hit the race every time before trusting the fix"
kind: lesson
date: 2026-12-01
status: current
guard: tests/mesh/run.sh shared_volume (a trim before any sighting)
links: [trim-took-a-shared-volumes-copy, shared-volumes-marked]
from: 2026-12-01-structure-and-superblocks
modified: 2026-12-01
metadata:
  type: feedback
---

**What happened.** Trim's thinning of a second copy on this machine asks
no other member. On a volume two machines share, one machine thinned
copies before it had seen that the other held them there: "beta's trim
took 52 blocks off the volume alpha mounts too".

**How it showed.** Once, in a full run of the mesh suite, by timing. With
the fix reverted, the scenario still passed: it didn't test the race
deterministically. A trim run before any sighting made it fail every
time without the fix ("took 3 blocks"), and pass with it.

**The rule.** A fix counts once its test fails without it. If a race
showed up once, make the scenario hit it every time before trusting the
fix.
