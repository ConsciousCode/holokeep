---
name: a-tag-heard-after-the-save
description: "claims were carried to a file's new version only by the device saving over it, and only those it had already heard; a tag arriving after the save stayed on the old version (mesh edits failed 1 in 8); now nodes carry late claims from other devices' signs"
kind: lesson
date: 2026-12-29
status: current
guard: whats_said_late_of_a_file_saved_over_is_carried_to_it (src/store/tests.rs); mesh scenario edits, "the tag to be of it, once"
links: [grants-arrive-late]
modified: 2026-12-29
metadata:
  type: feedback
---

**What happened.** The `edits` scenario failed once in eight runs at "the
tag to be of it, once". One tagged `other.md`; two saved over it. Carrying
what was said of a file to its new contents ran only in two's set, over
the claims two had heard by then. The scenario waited for one's note to
reach two, not the tag said just after it, so now and then two saved
first: the note followed, the tag stayed on the old version, and nothing
looked at it again.

**The rule.** Anything worked out at one moment from "what's been heard
so far" must be worked out again when more is heard, as with grants
([[grants-arrive-late]]). `Catalog::carry_late` walks other devices' signs
from a cursor (`carried` in `audit_state`), paced, and carries any tag or
note whose contents are only an older version wherever they're named.
Carried claims are deterministic, so two nodes doing it make the same one.
