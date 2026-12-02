---
name: union-views-worked-out-whole
description: "holokeep SQLite: a UNION ALL view joined to a recursive walk is computed whole (74 ms a walk, daemon at 100% CPU); check new walks with EXPLAIN QUERY PLAN for AUTOMATIC indexes"
kind: lesson
date: 2026-11-29
status: current
guard: AGENTS.md, check a new walk with EXPLAIN QUERY PLAN (by hand)
links: []
modified: 2026-11-29
metadata:
  type: feedback
---

**What happened.** SQLite works out a `UNION ALL` view whole when it's
joined to anything (a recursive walk's `JOIN up ON a.value = up.id`), then
looks in it through a throwaway index. The history views took 74 ms per
walk whatever its size, which kept the daemon at 100% CPU through trims.
A constant (`a.value = ?1`) is pushed in fine.

**The rule.** Each history view has halves of its own
(`anchor_history_sets`, `_views`), and walks join each (`up_by_history`).
Check a new walk with `EXPLAIN QUERY PLAN` on a copy of the real repo,
looking for `AUTOMATIC` indexes or a `SCAN` of a big table. The guard is
by hand, so this lesson is only as strong as remembering it.
