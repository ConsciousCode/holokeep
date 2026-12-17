---
name: a-collected-sign-broke-the-chain
description: "collecting a sign once all it signs had gone left a gap in its key's chain: revoking the key would have trusted nothing signed before it, and losing a key's last sign would have made the next one a false fork"
kind: lesson
date: 2026-12-16
status: current
guard: unit tests a_collected_sign_keeps_its_place_in_its_chain, a_wave_of_whats_due_goes_in_turns; mesh scenario revoke
links: [history-is-a-reference, gone-after-a-ttl, a-scan-held-miny-45-s]
metadata:
  type: feedback
---

The rules for collecting claims asked only what a sign still says: nothing,
once all it signs has gone. But a sign is also a link in its key's chain, which
revoking follows back from the last sign trusted, stopping without a word at
the first one missing. Found by reading, before a wave of 334,000 claims came
due, and not seen to do harm. Every machine's copies of chains had gaps by then,
up to 1,553 for one key on miny; how many came from collecting, and how many are
signs it was never sent, isn't known.

What's collected now leaves a stub of its place. What was never sent is fetched
before revoking, rotating or splitting, and said if it can't be had.

Also: I'd told the user that nothing collected these reports, and offered to
build it, without reading the collector, which did.

**How to apply:** before something's let go of for having nothing left to say,
ask what else goes through it. Read what a mechanism does already before
designing its neighbour.
