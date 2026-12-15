---
name: a-breath-before-the-keep
description: "mesh `lost` flaked as a member held a block added with --copies 1: a breathing import's clock started before it had the write lock, so after waiting a second on the node it breathed at once, committing the block before its keep, and an audit copied it out by the mesh's copies"
kind: lesson
date: 2026-12-15
status: current
guard: unit test a_breathing_batch_counts_from_when_it_has_the_lock
metadata:
  type: feedback
---

`lost` failed about one run in six in suite order, never on its own:
one's node never reported a block lost that `hk add --nocopy --copies 1`
had added and the file then changed, because three answered that it
held a copy. A keep of 1 copy means no copy anywhere else, so three
shouldn't have had one.

`batch_breathing` set its clock, then `batch` waited for `BEGIN
IMMEDIATE`. With the node writing, that wait can pass the 1 s a breath
waits, so the import's first `breathe` committed straight away: the
block, without the keep put after it. In the 110 ms breath, the trickle
audited the new block, weighed it by the mesh's 2 copies, and sent
three a copy. The suite's leftover nodes make that wait likelier, which
is why it never failed alone. Now the clock restarts once the batch has
the lock (0.8.32).

A second flake in the same scenario (one reading what it had just
fetched, as two made good the report) is still unexplained.

**Why:** a timer meant to bound how long a lock is held was started
before the lock was had, so time spent waiting counted as time holding.

**How to apply:** measure a hold from when it's held. When a scenario
says "this would happen if X came first", as `lost`'s comment did about
an audit weighing a block before its keep, look for every way X can.
