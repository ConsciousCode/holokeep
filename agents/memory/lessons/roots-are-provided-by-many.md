---
name: roots-are-provided-by-many
description: "seek providers of the stalled block; use gateways"
kind: lesson
date: 2026-11-27
status: current
guard: tests/mesh/kubo.sh
links: [relays-carry-almost-nothing]
modified: 2026-11-27
metadata:
  type: feedback
---

**What happened.** A DAG's roots are provided by many peers who hold
little under them: anyone who visited a site's front page. Many
providers are HTTP-only trustless gateways, or reachable only through
relays or over QUIC. A site that wouldn't fetch at all came at 400 KB/s
once gateways were used.

**The rule.** A stalled fetch looks for providers of the block it's
waiting on, in the DHT and from a delegated router (`delegated-ipfs.dev`,
Routing V1), which knows far more providers than the DHT. The router
learns what's sought, so it's asked only when a fetch stalls. HTTP
gateways are used as sources.
