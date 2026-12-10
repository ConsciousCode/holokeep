---
name: no-answer-isnt-no
description: "the lost scan fetched trimmed copies back and counted unanswered or unreadable wants as 'doesn't have it', so busy members got 45 GB reported lost while holding it"
kind: lesson
date: 2026-12-10
status: current
guard: unit tests what_s_lost_is_what_no_member_answers_it_holds, a_scan_reports_only_what_no_member_has; mesh scenario lost (the report taken back without fetching)
modified: 2026-12-10
metadata:
  type: feedback
---

The daily lost scan took as candidates blocks with a `holdings` row and no
copy here. Collection clears the holding; trimming doesn't, so every copy
trimmed because others held it was a candidate. The scan then *fetched*
the candidates (undoing the trim), and a fetch counts a want that timed
out the same as a "missing" answer, while a member that couldn't read its
database answered "missing" too. With ender's disk full and the node
trimming hard, and members' databases busy, ender filed 91,662 reports
(45 GB) between 2026-11-28 (the day trim-by-least-used landed) and
12-07. Reading two of those files fetched their chunks from theseus in
seconds. Fixed in 0.8.11: the scan asks with the check adverts
(`hk block where --ask-all`), reports only when every member asked
answered and none holds it, and re-asks about reported blocks, tombing a
report once a member says it holds the block.

**Why:** "I couldn't find out" and "it isn't there" are different
answers, and a report built from the first is a false alarm that other
nodes act on.

**How to apply:** when a verdict needs everyone's "no", keep "didn't
answer" as its own state all the way through, and never fold an error
into a negative answer. To check whether something exists elsewhere,
ask; don't fetch. And a report should be re-checkable, so a wrong one
heals.
