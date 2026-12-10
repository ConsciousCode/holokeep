---
name: the-planner-started-at-the-wrong-end
description: "is_public and same_as, asked of every Amino want, let SQLite scan every claim and every multihash before narrowing to the asked block, which kept miny's one core at 100%"
kind: lesson
date: 2026-12-10
status: current
guard: unit test what_each_want_asks_reads_no_whole_table (EXPLAIN QUERY PLAN of is_public, same_as, lost_since, keeps and the six dissolved-claim lookups reads no whole claims, multihashes or claim_targets, nor searches claims by a NULL claim)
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

The same shape turned up again in 0.8.14, through a frame-pointer
build of hk on miny. `lost_since` (each trickle) walked
`claim_targets` from the cursor across every kind of claim, then sorted,
to keep 256 lost ones. Pinned, it's under a millisecond, against 0.79 s
cold. `keeps` (each tend) read all 332k claim targets to find 12
keeps, as `claims` has no index on `kind`. A plain index on `kind` made
lost lookups by block *worse*: the planner walked all 111k lost claims
through it. A partial index (`WHERE kind = 'keep'`) can't be chosen for
any other kind. The same guard test now checks both.

And again in 0.8.15, the worst of the three: `find_dissolved`, run for
each claim a member's structure notice names, searched `claims` by
`claim IS NULL`, which every dissolved claim matches (111,855 on miny,
almost all lost reports). ~7 ms a claim, growing with every report, so
miny climbed back to 90% the longer it ran. From the target it's
~0.05 ms. A search on an index can be a walk: "SEARCH ... (claim=?)"
over a NULL that most rows share.

**Why:** a query that's cheap for one block can turn into a table scan
as soon as the planner picks the other end of a join, and nothing fails;
it just gets slow on the busiest, smallest node.

**How to apply:** for a query run per request, write the join from
the narrow side and pin it with `CROSS JOIN`, then check its plan in a
test, as [[union-views-worked-out-whole]] says for walks. Prefer a partial index to an index on a column with one huge value.
When profiling a daemon, sample a process whose binary hasn't been
replaced since it started. On a small box, a frame-pointer build
(`RUSTFLAGS="-C force-frame-pointers=yes"`, `perf record -g`), read on
ender, beats DWARF unwinding by far.
