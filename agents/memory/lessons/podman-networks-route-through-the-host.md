---
name: podman-networks-route-through-the-host
description: "filter addresses in tests"
kind: lesson
date: 2026-11-26
status: current
guard: tests/mesh/kubo.sh (Swarm.AddrFilters)
links: [kubo-dht-ignores-private-addresses]
modified: 2026-11-26
metadata:
  type: feedback
---

**What happened.** Podman networks route to each other through the host,
so a "NAT" network can still be dialled into from another Podman
network. `--internal` cuts a network off entirely. The test image has no
`ip` command.

**The rule.** kubo.sh keeps the fetcher out with `Swarm.AddrFilters`.
Use `hostname -I` for addresses.
