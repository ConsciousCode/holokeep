---
name: grants-arrive-late
description: "holokeep mesh race: a message can arrive before the grants that make sense of it; never judge by grants once and forget, re-judge when grants change or answer \"can't tell yet\""
kind: lesson
date: 2026-11-27
status: current
guard: tests/mesh/run.sh shared; src/store/tests.rs unplaced_blocks_are_declined
links: [members-dialling-at-once]
modified: 2026-11-27
metadata:
  type: feedback
---

**What happened.** Grants travel on their own protocol, so anything a
machine receives may arrive before the grants that make sense of it. Two
bugs came from judging such a message once, against the grants as they
were, and never again. A member told about a user it hosted before the
grants recognized that user took itself to host no one. A guest told
about shared claims before its grants arrived wanted nothing, and was
never told again.

**How it showed.** The `shared` scenario failed now and then. Fixed in
`2053e0b`.

**The rule.** When something is judged by grants, keep what was said and
judge it again when the grants change. Or have the other side say "can't
tell yet" (`unplaced`) rather than "nothing".
