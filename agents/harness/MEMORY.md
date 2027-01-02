# What a session should always be able to recall

This folder is Claude Code's auto-memory (`autoMemoryDirectory`), so every
note here can be recalled by its `description` and this index is loaded
in every session. Keep it to what must always be recallable:

- the user's principles and standing preferences
- decisions that a reasonable-looking change would break without knowing
- lessons whose failure is silent or destructive
- where things stand (`state.md`)

Everything else goes in `agents/memory/` (decisions, lessons, reached
through `agents/memory/index.md` and the links in these notes) or
`agents/primary/` (episodes and compaction summaries: the raw record).
Rules in `AGENTS.md` are loaded anyway and need no note here. Facts about
the user go in `private/`, which git ignores. When a note here stops
being crucial, move it to `agents/memory/` and leave its links working.
Note format and kinds: see `agents/memory/index.md`.

## Principles and preferences
- [Homeostasis over hyperparameters](homeostasis-over-hyperparameters.md) — forces that balance over knobs; config states intent
- [Fewer moving parts](fewer-moving-parts.md) — extend what's there; offer the merge
- [Write for first-pass comprehension](write-for-first-pass-comprehension.md) — explicit, terms first, not compressed
- [No silent privilege](no-silent-privilege.md) — no standing root without the user's say
- [Refcounts over DAG walks](refcounts-over-dag-walks.md) — trim and collection by counts, not walks (proposed)

## Decisions a change could break
- [Copies are a balance](copies-are-a-balance.md) — worth `q^(k−n)` against cost `p/(1−p)`
- [Capacities are stated](capacities-are-stated.md) — every volume states one; no main volume
- [Structure stays with the catalog](structure-stays-with-the-catalog.md) — copied, never moved; claims travel along
- [History is a reference](history-is-a-reference.md) — live history goes only explicitly
- [What is public](what-is-public.md) — fetched never announced; private answers as missing
- [Users and devices](users-and-devices.md) — sealed root certifies devices; regimes separate
- [Transaction size](transaction-size.md) — only as big as keeps states valid
- [IPLD canonical model](ipld-canonical-model.md) — `src/ipld.rs` abandoned
- [Stores intern per database](stores-intern-per-database.md) — ids never cross databases

## Lessons that fail silently
- [Grants arrive late](grants-arrive-late.md) — re-judge when grants change
- [Members dialling at once](members-dialling-at-once.md) — simultaneous open; log before guessing
- [Union views worked out whole](union-views-worked-out-whole.md) — EXPLAIN QUERY PLAN new walks

## Now
- [State](state.md) — what's done and what isn't
- [miny is fair game](miny-is-fair-game.md) — ssh in to diagnose; changes still said first
- [perf on request](perf-on-request.md) — the user sets perf_event_paranoid=1 when asked; just ask
- [To do](todo.md) — the user's to-dos and what sessions owe
