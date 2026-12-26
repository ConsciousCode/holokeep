# 2026-12-21 to 12-25: asks, job tags, the fetch that gave up, untagging by rm

Session e192368d-009a-485e-9ebe-700e9948933c, continued from
[[2026-12-20-chunkers]] through several compactions.

**Done** (summaries of the earlier parts are in
`agents/primary/private/summaries/`):
- `hk.ask` (0.21.0), ask forwarding (0.22.0), `XDG_RUNTIME_DIR` in shells
  (0.22.1), `jobs/tag` and `--each` backoff (0.22.2), unread inputs keep
  nothing (0.22.3), `attrs.toml` and job tags with `unreviewed` (0.22.4).
  IMDb data on theseus; `movie-facts` and `tag-movies` pinned there.
- 0.22.5 logged who a fetch asked, unanswered wants and unreadable blocks.
- 0.22.6: an overlay whose anchor was let go of is let go of and never
  committed again. Ender's stray `…5emi` (tombed by `hk anchor rm`, root
  collected, retried every ~50 s) went at 16:10 on 12-25, with two others.
- 0.22.7: `~.` and `~~` in `hk shell`, via `Client::hang_up`.
- 0.22.8: a fetch waits for a member that left a want unanswered till it's
  heard from (reconnect or ping) or a minute; a second unanswered want is
  "missing". Mesh scenario `rejoined` pauses the only holder.
- 0.22.9: a path where nothing's found is looked up again after asking the
  mount to commit (`hk tag add` of a file just written).
- 0.22.10: `rm` under `tags/<tag>/` untags; 0.22.11 fixed it deadlocking.
- Bubby's "0.19.0": Ezra's PATH found an old `~/.local/bin/hk`; fixed by
  the user.

**Surprised**: a dropped connection counted as "doesn't have it"; asking
again went down the same dead link; `run.sh` builds from the working tree,
so my first "red against 0.22.7" wasn't (said in the 0.22.9 commit);
`podman network disconnect` is noticed at once, unlike a hotspot; `hk node
version`'s "this" is the binary typed, not the node. And 0.22.10 hung the
user's `rm` in D state on first use: the FUSE unlink handler already held
the write lock the new code took again. Found from `/proc/*/task/*/wchan`
(ptrace is off here).

**Decisions** (the user's words): "let's fix that anchor first and then we
can add ~."; "you can write the mesh tests since those can run regardless.
Then we can do those 3 in order, but for #2 wouldn't that just be
/tags/unreviewed?"; "Yes rm from the tags folder should untag that file";
PAM put off: "Something closer to memoria might be needed first before it
really matters" ([[pam-waits-for-a-reason]]).

**Lessons**: [[an-unanswered-want-was-taken-for-missing]] (guards: unit
test and `rejoined`); [[an-unlink-took-the-write-lock-twice]] (guard: the
test unlinks holding the lock). Don't edit sources while a build or suite
runs from them (no guard). Log before guessing: 0.22.5's lines plus the
scenario found the fetch bug after two guesses missed.

**Open**: the user runs `~/bin/hk-update` for 0.22.11 on the other
machines; memoria-like memory before Ezra's user support and PAM; the
Wikipedia 9P bridge idea; non-each job retry backoff is in memory only.
