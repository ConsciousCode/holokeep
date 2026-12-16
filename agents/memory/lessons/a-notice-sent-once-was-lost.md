---
name: a-notice-sent-once-was-lost
description: "bubby denied two blocks it alone held: the notice of what links to a copy is sent once, after it, and dropped connections lost it, so the block was held but unaccounted for, and after a week denied"
kind: lesson
date: 2026-12-16
status: current
guard: unit tests what_links_to_a_block_is_had_by_asking, a_member_only_just_back_may_hold_what_s_looked_for
links: [what-is-public, no-answer-isnt-no, grants-arrive-late, structure-stays-with-the-catalog]
metadata:
  type: feedback
---

A copy is to take the structure linking to it along (`structure.rs`), but the
notice saying so goes once, from memory, and `OutboundFailure` drops it. bubby's
connections were dropping every few minutes when it took those copies, so
that's likely how they were lost; its log doesn't say which notice was.

Rather than make that one sending sure, a node asks once a day what links to
what it can't place (`Node::ask_what_links`): that mends it whatever broke
it, a restart or an older build too, within the week's grace.

The same day's other fault was of the same kind: a member just back, which
doesn't know yet that this node may ask, answers `Haves::default()`, as if it
held nothing. An answer with no offer in it is now no answer
(`Check::answered`), and a check says whom it couldn't ask (`Known::unasked`).

**Why:** both gave "I hold nothing" for "I can't tell", and both were believed.

**How to apply:** what's sent once and not checked needs something that
notices it never came, at the end that needs it. Left open: a push of what a
notice asked for may fail after the member's cursor has moved on, which loses
tags and the like on blocks already accounted for.
