---
name: kubo-replies-on-streams-of-their-own
description: "Amino takes Bitswap streams itself"
kind: lesson
date: 2026-11-26
status: current
guard: tests/mesh/kubo.sh; src/net/amino/inbound.rs
links: [kubo-wants-of-few-peers]
modified: 2026-11-26
metadata:
  type: feedback
---

**What happened.** Kubo sends each Bitswap reply on a stream of its own,
and never resends one that's lost. libp2p-stream hands inbound streams
over a channel with no room in it and resets the overflow, so replies
were lost.

**The rule.** Amino takes Bitswap streams with its own behaviour
(`src/net/amino/inbound.rs`).
