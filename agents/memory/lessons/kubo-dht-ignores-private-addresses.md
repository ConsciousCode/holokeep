---
name: kubo-dht-ignores-private-addresses
description: "tests use public-looking ranges"
kind: lesson
date: 2026-11-26
status: current
guard: tests/mesh/kubo.sh; tests/mesh/run.sh amino
links: [podman-networks-route-through-the-host]
modified: 2026-11-26
metadata:
  type: feedback
---

**What happened.** Kubo's WAN DHT ignores peers with only private
addresses, and its LAN DHT is a different protocol
(`/ipfs/lan/kad/1.0.0`). The bootstrap peers have RSA keys.

**The rule.** Tests use 11–13.0.0.0/24, not private ranges. The `rsa`
feature is on.
