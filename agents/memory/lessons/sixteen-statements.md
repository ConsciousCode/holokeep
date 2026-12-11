---
name: sixteen-statements
description: "rusqlite's prepare_cached keeps only 16 statements per connection by default; hk has ~400 call sites, so on busy paths 'cached' statements were compiled afresh as often as not"
kind: lesson
date: 2026-12-10
status: current
guard: unit test a_connection_keeps_its_statements_prepared (fails without the capacity: 16 of 200 kept)
modified: 2026-12-10
metadata:
  type: feedback
---

A profile of miny's Amino thread put ~12% of it in compiling the one
statement `volume::generation` asks every second, made with
`query_row` and never cached (fixed in 0.8.18). Asking why the rest
didn't show the same turned up a wider fault: `prepare_cached` is an
LRU of 16 statements per connection unless raised, and hk never raised
it, with 402 `prepare_cached` sites. A daemon going round audits, trims
and members' asks uses dozens in turn; past 16 each pushes out one it
will want again.

Fixed in 0.8.19: `Db::init` sets the cache to `STATEMENTS_KEPT` (1024),
and the uncached statements on hot paths (`anchor_state`'s
`data_version`, UnixFS puts, `sign_with`'s lock, `query_external`,
`named_now`) use `prepare_cached`. The unit suite went from ~84 s to
~61 s. What stays uncached runs once (migrations, maintenance) or reads
whole tables (`query_keys`).

When adding SQL on a path that runs often: `prepare_cached`, never
`query_row`/`execute` with text, which compile every call.
