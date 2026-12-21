---
name: compaction-keeps-less-than-the-tail
description: "trial (2026-12-20) on this session's 46 compactions: the latest raw transcript, at the summary's size, held more of what the turns after needed than the summary did; memoria-style recall (word seeds, then a search along parent links) did worse than either unless given the latest entries too"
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

**How to apply:** decisions go into notes as they're made (they already do), so a
compaction needs less retelling. Memoria is still untried where it should be strongest: a
new session, seeded from notes and episodes.
