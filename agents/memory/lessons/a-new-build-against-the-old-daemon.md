---
name: a-new-build-against-the-old-daemon
description: "restart the daemon and mount after installing"
kind: lesson
date: 2026-11-18
status: current
guard: older builds refuse newer repos (since bcebdee); AGENTS.md, "Running things"
links: [wiki-snapshot-lag]
modified: 2026-11-18
metadata:
  type: feedback
---

**What happened.** A new build of `hk` was run against the user's real
repo while their older daemon and mount were running. The new build's
views call SQL functions the old build lacks, so the mount's commits
stalled: a wiki edit was held for two days (2026-11-16 to 18).

**The rule.** Don't run a new build against `~/.holokeep` while the old
daemon and mount run. After `cargo install`, tell the user to restart
their daemon and mount.
