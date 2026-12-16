---
name: space-all-but-free-buys-a-second-copy
description: "mesh `lost` flaked as a member took a copy of a block kept once: rightly, since a member's odds of being out of reach are measured, whatever --copy-loss says, and on 100 GB machines holding 10 KiB a few seconds' absence outweighs what space costs"
kind: lesson
date: 2026-12-16
status: current
guard: scenario lost runs its members at 10M, where space has a price
links: [a-breath-before-the-keep, copies-are-a-balance]
metadata:
  type: feedback
---

`lost` needs a block no one else holds. It set `--copy-loss` to 1e-9, so a
second copy would be worth next to nothing. But half a copy's worth goes by
`node_loss`, which only starts from the copy-loss and then is what's
measured (`src/net/presence.rs`). One had counted 4.7 s of two being cut off,
of a week: a second copy was worth 3.9e-6, and space on three, 10 KiB of
100 GiB, cost 9.7e-8. So three took it, as it should.

It took two things at once: a look at who's connected while two was cut
off, and an audit in the second between the file being added and changed.
That's why it was rare, about one run in fifteen. With both held open it
failed; with the same, at 10M, it passed.

**Why:** I first took it for a fault in hk, and told the user so, as it
looked like [[a-breath-before-the-keep]].

**How to apply:** `--copies 1` isn't "only here": it's what a block settles
at when members are half full, and emptier ones take more. A test that
needs a lone copy must give space a price. KEEP=failed keeps the containers
of a run that fails.
