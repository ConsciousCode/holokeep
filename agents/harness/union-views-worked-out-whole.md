---
name: union-views-worked-out-whole
description: "holokeep SQLite: a UNION ALL view joined to a recursive walk is computed whole (74 ms a walk, daemon at 100% CPU); check new walks with EXPLAIN QUERY PLAN for AUTOMATIC indexes"
kind: lesson
date: 2026-11-29
status: current
guard: AGENTS.md, check a new walk with EXPLAIN QUERY PLAN (by hand); plan tests in src/store/tests.rs for the queries found
links: []
modified: 2027-01-01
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

**Again, 2026-12-01.** ender's daemon sat at 40–100% CPU, trims back to
back, each blocking the loop about a minute so members dropped. Two
checks whose answer is the same for every key ran once per key in
`Trim::start`: `droppable_volumes` scans all of `sightings` (no index on
`label`), 15.5 s a 512-block batch, now worked out once a batch and
passed to `can_drop`; and `holdings WHERE uid != ?1` scanned every row,
now `uid < ?1 OR uid > ?1`, which searches the primary key. So: look for
a per-key call whose answer doesn't hang on the key, as well as at plans.
To find such things on the live daemon, which can't be profiled
(`perf_event_paranoid` 4, ptrace limited to descendants), copy
`blocks.db` with `sqlite3 .backup`, point its `volumes` paths and the
`shards/VOLUME` label at the copy, run a build with symbols on it as a
throwaway node under gdb, and `kill -INT` it during `hk node trim`. The
release build keeps its symbols now for this.

**Again, 2027-01-01.** The standing-jobs thread on ender and miny read
115 MB a second from the page cache, 28,000 reads, every 2 s look,
and a quarter of miny's one CPU. With no `sqlite_stat1`, the planner
guessed: `pinned_devices` sorted by `d.multihash` by walking the whole
multihash index to find 5 `keep_on` rows (63 ms a call, now 0.14 ms
with `ORDER BY +d.multihash`); `served_by` read every claim for 4 serves
(now the partial index `claims_serve`); `names` read every claim target
for 9 names (now crossed from `name_claims`). `hk job ls` went from
177,607 reads to 16,350. Quicker than the copy above: a command that
asks the same (`hk job ls`) runs as gdb's child, so a breakpoint on
`unixRead` with `if ++$cnt % 3000 == 0` and `bt` samples where the reads
come from. Guard: `what_a_look_at_the_standing_jobs_asks_reads_no_whole_table`.
