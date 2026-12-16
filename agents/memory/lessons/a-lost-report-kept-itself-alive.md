---
name: a-lost-report-kept-itself-alive
description: "eight blocks on no machine were garbage rightly collected: the lost scan looked for any block something links to, and a lost report links to its block even once it's taken back, so it reported them again"
kind: lesson
date: 2026-12-16
status: current
guard: unit test a_report_of_a_lost_block_is_no_reason_to_miss_it
links: [no-answer-isnt-no, refcounts-over-dag-walks]
metadata:
  type: feedback
---

Eight small blocks (3 B to 24 KB) were on none of the four machines, and
`hk lost ls` named no file for them. All that linked to them, on every
machine, was `lost` claims from 11-28 to 12-05, some since taken back. No kept
node on ender lacked a directory or file node beneath it, so nothing hidden
led to them either. Likely superseded versions of files, collected as they should be.

A candidate is now what something kept reaches (`kept_for_acting`), not what
anything links to. Of 108 lines of `hk lost ls`, 91 were reached and 17 weren't,
and the 17 were exactly those it couldn't name.

**Why:** I told the user "eight blocks really are gone" and looked for a
fault in trimming. The question that answered it was theirs: "what is
referencing them? Are they referencing each other? Do we even know?"

**How to apply:** "something refers to it" counts our own bookkeeping too. Ask
what keeps it. And ask who wants a missing thing before asking who lost it.
