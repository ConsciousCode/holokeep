---
name: a-scan-that-said-nothing
description: "The lost scan took back none of ~94k false reports for days: it sent ~184 batches at once, most timed out, one timeout voided a member's other answers, a member away voided everything, and it only ever logged when something changed"
kind: lesson
date: 2026-12-10
status: current
guard: unit tests a_scan_asks_a_batch_at_a_time (fails with every batch in one check: 3 adverts waiting at once) and a_scan_reports_only_what_no_member_has (fails when nothing is settled with a member away)
modified: 2026-12-10
metadata:
  type: feedback
---

`hk node scan-lost` printed nothing on ender and theseus and timed out
(`os error 11`, the client's 10 s read timeout) on miny and bubby, while
~94k reports on ender and ~82k on miny stayed. Sampled with
`hk block where --ask-all`, all of them were held by theseus and bubby.

Four faults, each silent:

- The scan put all ~94k blocks in one check: ~184 adverts of 512 per
  member, sent at once. A member answers one in ~5 to 10 s, one after
  another, so everything past the first minute timed out.
- `Known::asked` is per member: one timed-out advert dropped the member,
  and with it its answers to every other batch.
- With any member away, the scan asked no one, though taking a report
  back needs only one member that holds the block. A node scans 10
  minutes after starting, often before its members reconnect after
  `hk-update`, and then waited a day.
- `settle_lost` logged only when it changed something, and the result
  went only to the daemon's log, so "nothing taken back" looked like
  "nothing to do".

Fixed in 0.8.16: the scan asks a batch at a time, one check each, settled
as it's answered; with members away it still asks the rest and only
takes back; `scan-lost` waits as long as choosing takes and says what it
started, and the log says what each scan came to.

I first blamed an unnamed certified device that no machine had
connected (`12D3KooWFsRG…`). It was bubby's account key from
`hk device split`, signing actively, and no member at all. The member
list (`mesh_members`) showed that within a minute. Read the list the code
reads before naming a culprit. See [[the-planner-started-at-the-wrong-end]].
