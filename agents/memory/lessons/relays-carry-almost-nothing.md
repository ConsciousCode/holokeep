---
name: relays-carry-almost-nothing
description: "Kubo relays punch through, they don't carry"
kind: lesson
date: 2026-11-27
status: current
guard: none automatic; seen on the real network
links: [roots-are-provided-by-many]
modified: 2026-11-27
metadata:
  type: feedback
---

**What happened.** A Kubo relay cuts a circuit after 2 minutes or
128 KiB, and Kubo serves no Bitswap over a relayed connection. Data
flows only once DCUtR has punched through, which mostly takes QUIC. TCP
simultaneous open between rust-libp2p and Kubo fails.

**The rule.** Treat a relayed connection to Kubo as a way to punch
through, never as a way to move data.
