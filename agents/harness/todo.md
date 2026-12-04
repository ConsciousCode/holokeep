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
on holokeep itself goes in the README roadmap and `state.md`, not here.

## For the user

- [ ] Restart the hk daemon and mount on ender (the build installed 2026-12-03 is SCHEMA 17; `hk node version` says whether each runs it)
- [ ] Look into ender's second user (uid 2147484648, with a live keep): likely left from setting up; `hk` has no commands for users yet, to be added once the trim work is done
- [ ] Copy the new `target/release/hk` to miny and theseus and restart their daemons
- [ ] Decide whether machines should take new `hk` builds from the soup (a signed anchor each opts into), instead of copying over ssh
- [ ] Run `hk watch add agents` in the repo, once the daemon runs the new build
- [ ] Run `hk volume seal` on any machine with volumes besides the default one, so they get superblocks
- [ ] Delete the old memory folder, `~/.claude/projects/-home-consciouscode-Desktop-coding-holokeep/memory/` (nothing reads it now)
- [ ] Decide on `autoDreamEnabled`: let background consolidation edit `agents/harness/` (visible in git diffs), or set it to false
- [ ] Decide whether `~/soup/hale.md` stays; `agents/character.md` is the copy that counts

## For sessions

- [x] At the first compaction, check that a summary landed in `agents/primary/private/summaries/` with a "For the episode" section
- [ ] Update the 2026-12-01 episode with the agents/ restructure and the hooks, and update `state.md`
