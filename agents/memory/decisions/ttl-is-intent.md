---
name: ttl-is-intent
description: "how long a member may be away; watermarks gone"
kind: decision
date: 2026-11-28
status: current
links: [homeostasis-over-hyperparameters]
modified: 2026-11-28
metadata:
  type: project
---

**Decision.** `ttl` is how long a sighting is believed, so how long a
member may be away. That's intent about one's machines, hence config.
The audit trickle's pace (8 samples a life) and collection's grace
follow from it.

**Replaced.** The watermarks (`low-water`, `high-water`) are gone. The
keys still parse, with a warning, since the config denies unknown keys.
