---
name: todo
description: "the shared to-do list: things the user means to do (shown at every session start by a hook) and things sessions owe; tick or remove items as they're done"
kind: state
date: 2026-12-01
modified: 2026-12-02
metadata:
  type: project
---

Tick an item (`- [x]`) or delete it once it's done. Unticked items under
"For the user" are read out at the start of every session by
`.claude/hooks/session-start.sh`, so a session can remind the user. Work
on holokeep itself goes in `docs/roadmap.md` and `state.md`, not here.

## For the user

- [x] Copy the new `target/release/hk` to miny and theseus and restart their daemons
- [ ] Decide whether machines should take new `hk` builds from the soup (a signed anchor each opts into), instead of copying over ssh
- [ ] Run `hk volume seal` on any machine with volumes besides the default one, so they get superblocks
- [ ] Delete the old memory folder, `~/.claude/projects/-home-consciouscode-Desktop-coding-holokeep/memory/` (nothing reads it now)
- [ ] Decide on `autoDreamEnabled`: let background consolidation edit `agents/harness/` (visible in git diffs), or set it to false
- [ ] Decide whether `~/soup/hale.md` stays; `agents/character.md` is the copy that counts
- [ ] After some days of `hk shell` (from 2026-12-19): is `hk derive seen` useful, or mostly noise? What was signed, forgotten and left says which; decide before building more on it
- [x] `hk shell`: ssh's `~.` escape, to cut off a session frozen by a dropped connection (the user asked, 2026-12-25)
- [x] A fetch gave up on blocks ender held ("5 blocks aren't here or on any connected member" on miny, 2026-12-24): 0.22.5 logs who was asked when it happens; read those lines the next time it does. Suspect: a member reconnecting isn't asked, so the other holder's "missing" ends it. Found by the mesh scenario `rejoined`: an unanswered want counted as missing; 0.22.8
- [x] Ender's mount retries every ~50 s to commit anchor `…5emi`, which was let go of (`hk anchor show` says unset), asking the mesh each time for a root no one has (0.22.6 lets such an overlay go)

## For sessions

- [x] At the first compaction, check that a summary landed in `agents/primary/private/summaries/` with a "For the episode" section
- [ ] From about 2026-12-26, ask the user how `hk derive seen` has been, and look at what's listed with them
- [ ] From about 2027-01-08, judge the recall hook by `agents/primary/private/recalled.jsonl`: how often was what it showed opened after? And the passages of earlier sessions it brings up on a first message (`remembered`): were they used?
- [ ] Update the 2026-12-01 episode with the agents/ restructure and the hooks, and update `state.md`
- [ ] Once the user's made a real bulk edit through the mount on 0.22.17 or later, read `journalctl --user -u holokeep` for `waited`, `has waited` and `held` lines: who holds the database's and the mount's write locks, for how long. Then decide between one writer process, giving way when someone waits instead of every second (`BREATHE_EVERY`), and shorter transactions; and look at why the node's standing jobs thread spends its time re-reading the schema (`sqlite3InitOne` in perf)
- [ ] The first `ls --color` of `jobs/tag-movies/out` (1004 entries) took minutes on 2026-12-26 with no fetch over 1 s and no lock wait over 100 ms logged, and was 0.23 s warm; the cause is unknown (fetching was guessed, wrongly: listings already prefetch in one batch). 0.22.20 logs a per-minute tally of mount requests over 50 ms: read it (`requests of the mount's`) after the next slow listing of something new
- [ ] Mesh flakes seen 2026-12-31, each a bug till shown otherwise. (1) `quic`: "waited 60s for one and two to be connected over TCP", 2 of 6 alone on 0.23.14 and 1 of 4 on 0.23.15; (2) `quic` in the full suite: "parcels isn't connected over QUIC any more", the QUIC link closed by peer (code 0) and redialled, also seen on 0.23.14; (3) `cache` in the full suite only: its trim let go of all 6 blocks, the one it read too, with 7 members up (passes 5 of 5 alone; not yet run against 0.23.14). The scenario's on_fail prints neither one's peers nor cache's fill: add those first
