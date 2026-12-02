---
kind: lesson
date: 2026-11-26
status: current
guard: tests/mesh/kubo.sh
links: [kubo-replies-on-streams-of-their-own]
---

**What happened.** Kubo asks for blocks only from peers it has had
blocks from, LAN peers, peered peers and a few at random
(`Internal.Bitswap.BroadcastControl`). So what hk only serves reaches a
Kubo only if that Kubo peers with hk. Kubo also keeps about 1024 wants
per peer.

**The rule.** Fetching is windowed: 256 wanted at once, each from one
source, moved to the next source after 3 s or a DONT_HAVE. Connected
peers are only asked whether they have a block.
