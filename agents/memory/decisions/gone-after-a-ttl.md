---
name: gone-after-a-ttl
description: "a member watched away for a whole ttl (7 days) is gone: the lost scan no longer waits for it to answer, so a dead machine doesn't stop every report of a lost block"
kind: decision
date: 2026-12-16
status: current
links: [copies-are-a-balance, homeostasis-over-hyperparameters, no-answer-isnt-no]
metadata:
  type: project
---

A block's reported lost only when every member was asked and answered. The user
had wondered about "some kind of fuzzy policy based on the probability it's
actually lost given repo sizes or something", and said yes to a rule for
machines gone for good.

The rule is the `ttl`, not a chance and a threshold: a copy seen that long ago
is no longer believed in, so audits and trims count that machine out by then
already. `Presence::gone` counts only time watched, unbroken: a spotty
member is still waited for, and a week with this node off isn't a week away. If
every member's out of reach, it's this node that's cut off, and it reports
nothing.

**Why not looser:** the user asked "is there actually a problem with false
reports from a spotty neighbor if they get undone anyway?" To the data, no. They
do cost room for a while: a retracted report is collected, and its tomb after
it, but only after a week, and only once every member's answered. On 2026-12-16
ender had 176,962 reports and as many tombs, 42% of its 835,345 claims, the
first of them due that evening. (This note first said they were never
collected, which was wrong.)

**How to apply:** false reports cost a week's room and no more, so this could be
loosened if it ever waits too long.
