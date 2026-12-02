---
name: what-is-public
description: "holokeep and Amino: everything private by default; public claims serve or announce roots; fetched blocks are served but never announced; a private block answers exactly like a missing one"
kind: decision
date: 2026-11-24
status: current
links: [public-pull-not-push, users-and-devices, amino-phase-two]
modified: 2026-11-24
metadata:
  type: project
---

**Decision.** The user's rules for what holokeep gives to Amino:
- Everything is private by default. A `public` claim makes its roots,
  and everything they link to, public. In `serve` mode they go to anyone
  who asks by CID; in `announce` mode the roots are also provided on the
  DHT. Only roots are announced, like Kubo's `roots` strategy.
- What's fetched from Amino is served back by default ("if someone
  wanted it once someone else may want it again") but **never
  announced**: indexers keep provider records long after they lapse.
  `--private` keeps a fetch to oneself.
- A private block gets exactly the answer a missing one does, with the
  same timing.
- Whether a block is public is looked up in stored tables
  (`public_units`, `public_reach`, `public_edges`), never by walking up
  through parents per request: that walk lets anyone force a scan of
  every parent of a widely shared block.
- Bitswap holds nothing for anyone; its ledger is only for fairness.
  (The user first read "swap" as enforced tit-for-tat; corrected
  2026-11-26.)

**Details.** Public anchors and groups (2026-11-25) are stored per unit;
a unit's reach stops at other units, so a change re-walks only that
unit.
