---
name: tolerance-made-copies-worthless
description: "shared risks said every extra copy was worth 0"
kind: lesson
date: 2026-11-28
status: current
guard: the mesh suite, where every Podman copy shares one disk risk; src/net/trim.rs copies_here_are_worth_what_they_add_to_each_count
links: [copies-are-a-balance]
modified: 2026-11-28
metadata:
  type: feedback
---

**What happened.** The first balance counted a block's copies by
tolerance: how many failures it takes to lose every copy. In the Podman
tests every copy has the same risk, `overlay:overlay`, so every copy
past the first was worth 0. Members dropped them, and an offline member
couldn't edit. Earlier, the same shared risk had blocked pushes on a
single machine, which explained an old mystery of the trickle never
copying anything.

**The rule.** `k` counts the members holding a copy (a shared volume
label once), not tolerance. Risks that every copy shares say nothing
about which copy to keep.
