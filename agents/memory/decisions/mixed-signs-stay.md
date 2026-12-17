---
name: mixed-signs-stay
description: "a sign that mixes live claims with collected ones is left as it is, not signed again for the live ones: it saves little, and revoking with --until would trust less"
kind: decision
date: 2026-12-16
status: current
links: [gone-after-a-ttl, a-collected-sign-broke-the-chain, history-is-a-reference]
metadata:
  type: project
---

The user first said "Yes go ahead" to signing the live claims of mixed signs
again, so the big old signs could go. Measured, they said "Yeah let's stop
that".

**Why:** on ender it's 45 signs naming 487,040 claims that will have gone, about
28 MB of 1.56 GB. A claim signed again counts as signed on the new date, so
revoking the key with an earlier `--until` would stop trusting it: some are
keeps and anchors' sets.

**How to apply:** don't re-sign for tidiness. If these signs ever cost much more,
look for a way that leaves when a claim was first signed as it is.
