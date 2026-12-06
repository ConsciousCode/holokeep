---
name: a-question-on-an-unchecked-premise
description: "asked the user to choose how the shard/work split should keep files' mode and mtime, saying the mount showed them for work files; it never had (every file shows 0644 and the mount's start time, chmod and touch are ignored), so the choice was made on a false trade-off and had to be asked again"
kind: lesson
date: 2026-12-06
status: current
guard: no guard yet (practice: read the code that shows a thing before telling the user what it shows)
links: [write-for-first-pass-comprehension, commits-read-every-work-file]
metadata:
  type: feedback
---

**What happened.** Planning to fold committed files out of `work/` into the
shards, I saw that files read from an anchor's value get the mount's start
time and fixed permissions (`attr_with` in `src/mount.rs`), assumed files in
`work/` showed their real ones, and asked the user how to keep mode and
mtime through the split: record them in UnixFS, accept the loss, or drop
the split. They chose to record them. Half-way into that I read `attr_with`
whole: it's the same for every file, work or not, and `setattr` handles only
size. Nothing was being lost. I said so and asked again; they chose the
split first and modes after (the half-built code is in `git stash`,
"modes: UnixFS mode and mtime, half built").

**What was learned.** A question to the user costs their attention and binds
what follows; its premise deserves the same check as a claim in a commit
message. The function that decides what's shown was one screen away.
