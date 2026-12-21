---
name: compaction-keeps-less-than-the-tail
description: "trial (2026-12-20) on this session's 46 compactions: the latest raw transcript, at the summary's size, held more of what the turns after needed than the summary did; memoria-style recall (word seeds, then a search along parent links) did worse than either unless given the latest entries too; at a session's start, recall from earlier transcripts by the first message beat what is loaded now (7 of 9, none lost)"
kind: lesson
date: 2026-12-20
links: [recall-is-pushed, wasm-compiled-once]
metadata:
  type: project
---

The user's memoria (`~/soup/coding/memoria`) replaces a linear chat log with a DAG of
memories: seeds by similarity and recency, then a bounded search both ways. The user, on
trying it against compaction: "your proposed experiment is a good idea and you can start
that."

**The trial.** Each compaction of session b6ebcb71: what came before, as entries linked by
their parents; the summary; and the turns after. What was needed: paths, identifiers,
versions and flags seen before and used after, either written by me before a tool showed
them again ("from memory"), or brought back by a tool ("fetched again"). Each context the
size of its summary:

| context | from memory | fetched again |
|---|---|---|
| summary | 12% | 4% |
| latest transcript | 19% | 6% |
| memoria, seeds from my last messages | 11% | 2% |
| memoria, seeds from the next message | 11% | 3% |
| the same without the latest entries | 6% | 2% |
| the same with the last 40 entries | 18% | 6% |

The latest transcript beat the summary in 33 and 35 of 46.

**Why:** within a session, what's needed next is what was just done.

**What it can't say:** it counts names, not reasons; the summary keeps the user's
decisions, which aren't counted. "From memory" favours what I had in context. One
session, and I'm the one remembering.

**At a session's start** (the same day; the user: "Yes" to trying it offline). At the 9 real
starts of this project's transcripts, and 52 compactions taken as starts: what a new session
loads now (AGENTS.md, character, MEMORY.md, state.md) against memoria at that size, seeded by
the first message, over the notes and wiki as git had them, and over all earlier transcripts:

| | starts: from memory | fetched again | beats what's loaded, of 9 |
|---|---|---|---|
| loaded now | 13% | 4% | |
| memoria, notes | 6% | 3% | 2, loses 5 |
| memoria, transcripts | 28% | 5% | 4, loses 1 |
| memoria, both | 27% | 4% | 6, loses 0 |
| half loaded, half memoria | 29% | 5% | 7, loses 0 |

At compactions, what's loaded did about as well as the best (half and half: 17% to 15%,
23 wins to 27). The notes do worst, as they're plain prose with few of the names counted;
the transcripts are full of them. So this favours transcripts, and 9 starts is few; but
"from memory" favours what was loaded, which memoria beat anyway.

**How to apply:** decisions go into notes as they're made (they already do), so a
compaction needs less retelling. At a start, recall from earlier transcripts by the first message looked worth trying live: the user said "Yes", and since 2026-12-20 `recall.py` does so, about 14,000 characters, logged as `remembered` in `recalled.jsonl`. Judge it with the notes it shows: were passages of it used in the turns after?
