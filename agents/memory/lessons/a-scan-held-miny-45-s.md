---
name: a-scan-held-miny-45-s
description: "ender and theseus dropped miny ten minutes after each start: its daily scan for lost blocks looked up 110,986 of them in one go, 45 s in which it answered no ping, so members took it for gone"
kind: lesson
date: 2026-12-16
status: current
guard: unit test a_scan_looks_up_a_batch_at_a_time
links: [union-views-worked-out-whole, miny-ran-only-while-logged-in, every-tomb-read-to-connect]
metadata:
  type: feedback
---

The scan asked members 512 at a time, so it looked as though it went in
batches; but it looked up every block once held here and now not, which on a
machine that trims is most of the mesh, before asking the first. A ping
unanswered closes the connection (`node.rs`, `ping::Event`), which both
home machines did within seconds of each other, 30 s in.

It's a page at a time now (`lost_candidates_after`), by `holdings`' index and
`NOT EXISTS`: `NOT IN (SELECT block FROM blocks)` worked the whole view out,
6.9 s on miny, against 0.39 s for all the pages.

**Why:** both ends' logs said "closed" or "reset", as a bad network would,
and I was watching for the network to be bad. The line that told was miny's
own "took 45006 ms".

**How to apply:** when a member's dropped by several others at once, look
first at what it was doing itself. Anything that goes over every block must
let the node answer between pages.
