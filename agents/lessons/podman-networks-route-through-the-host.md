---
kind: lesson
date: 2026-11-26
status: current
guard: tests/mesh/kubo.sh (Swarm.AddrFilters)
links: [kubo-dht-ignores-private-addresses]
---

**What happened.** Podman networks route to each other through the host,
so a "NAT" network can still be dialled into from another Podman
network. `--internal` cuts a network off entirely. The test image has no
`ip` command.

**The rule.** kubo.sh keeps the fetcher out with `Swarm.AddrFilters`.
Use `hostname -I` for addresses.
