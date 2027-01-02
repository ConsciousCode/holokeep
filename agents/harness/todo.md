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
- Decide whether miny needs more memory (or a swap file): `~/.cache/mem-watch.log` on miny logs used and available memory and what rclone and hk hold, every 5 minutes, since 2027-01-01; rclone was OOM-killed there on 2026-12-31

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
- [ ] Mesh flakes seen 2026-12-31. (1) `quic`, one and two on QUIC alone for good: a member was dialled over QUIC before it listened over TCP, and nothing dialled it again; fixed in 0.23.17, guard `near_by_quic_alone_is_dialled_over_tcp`. (2) `quic`, "parcels isn't connected over QUIC any more": dials parcels gave up on (libp2p dials every address at once) were through at packets first and then closed, so for a moment packets had none; the scenario now waits for it. 0.23.18 dials a member first where it was last reached, alone, everywhere only if that doesn't do. (3) `cache`, in the full suite only: its trim let go of all 6 blocks, the read one too, with 7 members up; passes alone and didn't recur in 2 full runs. Its on_fail now prints its status, fill and holders: read that the next time
- [ ] Mesh flake seen 2027-01-01, full suite on 0.24.4 before commit: `revoke`, "one has all its signs, so there's no gap to mend": one already had the sign leaving made of its lone tag, which it's meant never to be sent. Passed 4 of 4 alone and the next full run. Signs are one a command, so it isn't two claims in one sign (guessed, wrongly). Reproduce with `KEEP=1` in a loop and look at how one came by that sign
- [ ] Nodes sharing a volume will need to tell each other what they write (the user, 2027-01-02: "It sounds like communicating between nodes with the same volume will be needed after all"). Google's change notices don't reach a remote in the app data folder, so rclone sees another machine's writes only once a folder's listing is due again, and miny's mount now keeps listings 1000 h (audits' second copies waited 0.6 s on each listing fetched again). Before a second machine shares the Drive volume: design it, or shorten that machine's and miny's `--dir-cache-time` and accept the waits. The user chose coordination (2027-01-02: "I would add the node coordination rather than shorten the listing cache"); it should also spare the catch-up scans, 2–10 s every 30 s on miny with no one else writing. The user's earlier idea: nodes with the same volume coordinate its index between themselves, without the shared state
- [ ] rclone's unit on miny now stops with `fusermount3 -uz` (2027-01-02): at its next restart, check the mount comes back without clearing a dead one by hand, and that the node attaches Drive (it needs starting again once the mount's back)
- [ ] Something between the home network and the internet corrupts packets going out, not coming in (found 2027-01-02): miny's sshd logged 165 "message authentication code incorrect" from the home address in two weeks, 53 on 2027-01-01; 400 MB from ender and from theseus over ssh to miny broke 3 times in 4, miny to ender and ender to theseus never. The router is the likely one (a corruption that passes TCP's checksum is one recomputed after it). It explained the test binary's "segfault" on miny: a damaged copy (an intact one, hash checked, ran). Each one ends a Noise-over-TCP connection of hk's; QUIC drops only the packet. For the user: the router (restart, firmware, hardware NAT offload off)
- [ ] Bandwidth: miny sent 95 GB in its first 26 h up (mostly filling the Drive volume) and still 280–800 KB/s on 2027-01-02, about 0.7–2 TB a month against DigitalOcean's 2 TB; rclone's uploads are most of it, QUIC can't be told apart without root. Give hk counts of bytes sent and received, by peer and by kind, in `hk node status`, then see what's steady
- [x] rclone on miny sat at about 75% CPU with nothing to upload (2027-01-01, after 0.24.3): Go collecting garbage under `GOMEMLIMIT=250MiB`; 2–4% at `700MiB`
- [x] A dead mount (rclone stopped without unmounting: "Transport endpoint is not connected", os error 107) stops the whole node on miny, and it can't start again till the mount's let go (the gateway's check-open fails on it): 2027-01-01, restarting rclone-drive. Treat it as a missing volume, as 0.24.1 does a folder that's gone; reproduce in `scripts/rclone-volume.sh` by killing one rclone. Fixed in 0.24.6: left unattached; `rclone-volume.sh` kills a mount, and `a_volume_that_cant_be_read_leaves_the_repo_opening_without_it`
