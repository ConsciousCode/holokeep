---
name: the-planner-started-at-the-wrong-end
description: "is_public and same_as, asked of every Amino want, let SQLite scan every claim and every multihash before narrowing to the asked block, which kept miny's one core at 100%"
kind: lesson
date: 2026-12-10
status: current
guard: unit test what_each_want_asks_reads_no_whole_table (EXPLAIN QUERY PLAN of both queries has no SCAN c or SCAN m)
modified: 2026-12-10
metadata:
  type: feedback
---

miny, the only node running Amino, sat at ~100% CPU, all of it in the
"amino" thread, and dropped off the mesh now and then. perf showed ~95%
of the time in SQLite stepping rows, with a Bloom filter. Its
`is_public` and `same_as` queries run for each want a Kubo peer sends,
and Kubo sends wants to every peer it's connected to. Both join a
recursive CTE (the units or the class of the one block asked after) to
a big table. With no `sqlite_stat1` the planner guessed, and put the big
table first: `SCAN c` over ~140k claims in `is_public`, and `SCAN m`
over 541k multihashes in `same_as`, each probing a Bloom filter of the
CTE. That's ~25 ms a want with the database in memory, and more on a
956 MB VPS reading pages from disk. Fixed in 0.8.12 by `CROSS JOIN`,
which holds SQLite to the order written. Both now take well under a
millisecond.

perf couldn't name hk's own functions at first. The daemon's binary had
been replaced on disk since it started, and miny's perf files couldn't
be read on ender. What found the queries was reading the code on the hot
path and running EXPLAIN QUERY PLAN on a copy of miny's database.

**Why:** a query that's cheap for one block can turn into a table scan
as soon as the planner picks the other end of a join, and nothing fails;
it just gets slow on the busiest, smallest node.

**How to apply:** for a query run per request, write the join from
the narrow side and pin it with `CROSS JOIN`, then check its plan in a
test, as [[union-views-worked-out-whole]] says for walks. When profiling a
daemon, sample a process whose binary hasn't been replaced since it
started.
