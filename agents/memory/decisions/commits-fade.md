---
name: commits-fade
description: how far apart an anchor's commits are kept follows a count of its commits that fades, rather than steps up and down (0.17.3); the user's yes, and the writers it was tried on
metadata:
  type: project
---

The user, to the delay shrinking steadily while a folder is quiet, "so only constant
writers like databases stay slow": "Delay shrinking sounds like a good idea, closer to
homeostasis too." (2026-12-19)

The wait is the count of commits, each fading over 2 h, cubed, times 8 ms; a sixtieth of it
spent quiet is enough instead. Simulated on writers, old rule and new:

| | commits, old | new | 95% wait at most, old | new |
|---|---|---|---|---|
| a save a minute or so, 2 h | 48 | 104 | 565 s | 36 s |
| typing with pauses, saved every 2 s, 2 h | 1,460 | 90 | 1 s | 143 s |
| never quiet, a day | 149 | 403 | 600 s | 231 s |
| every 10 s, a day | 8,640 | 549 | 1 s | 170 s |

**Why:**
- Shrinking with quiet alone isn't enough: ten saves and a database that writes every 10 s look the same
  at first, and only going on for hours tells them apart. So it's a count that fades.
- The old steps failed both ways: a person could be left at 10 min, and what paused over 2 s between writes
  was never slowed.

**How to apply:** the costs are more versions of what's always written (2.7 times), and a wait
for someone typing for hours. `pace=` in the rules holds one further back. Before changing the numbers, run
such writers through the new rule and the old.

Told that typing for hours now waits some 20 s, where it was 1 s: "20s is within a margin of
error for autosave so I think it's plenty" (the user, 2026-12-19).

See [[homeostasis-over-hyperparameters]].
