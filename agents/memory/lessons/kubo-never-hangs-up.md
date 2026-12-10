---
name: kubo-never-hangs-up
description: "Amino had only an idle timeout, but Kubo keeps its Bitswap stream to every peer open, so connections never idled and piled to ~1000 until miny ran out of open files or memory every ~35 minutes"
kind: lesson
date: 2026-12-10
status: current
guard: unit test past_the_most_it_keeps_the_peers_heard_from_least_lately_are_let_go (fails with trim disabled: all four peers stay)
modified: 2026-12-10
metadata:
  type: feedback
---

miny's "intermittent disconnects" were crashes: an OOM kill at 590 MB and
three exits on `Too many open files (os error 24)`, each 35 to 40
minutes after starting. Four minutes in, Amino already held ~380 TCP
connections to 365 Kubo nodes. libp2p keeps a connection alive while a
stream on it is open, and Kubo keeps its Bitswap stream to each peer
open, so the one-minute idle timeout never applied. Kubo itself trims to
32 to 96 with a connection manager; rust-libp2p has none. Fixed in
0.8.13: each tick Amino closes the connections of the peers heard from
least lately once it has more than a quarter of the open-file limit
(keeping fetch sources, peers being dialled for a fetch, and relays). It
also refuses new connections while the process uses over half the
machine's RAM (`memory_connection_limits`).

**Why:** an idle timeout bounds connections only if the other side ever
goes quiet, and a peer you don't control may never do that.

**How to apply:** any swarm that strangers can reach needs a bound that
closes connections, not just a timeout. On a node with a short uptime and
"disconnects", read `journalctl` for exits and OOM kills before
profiling.
