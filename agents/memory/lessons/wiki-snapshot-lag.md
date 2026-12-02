---
name: wiki-snapshot-lag
description: "check docs/wiki has the new text"
kind: lesson
date: 2026-11-27
status: current
guard: AGENTS.md, "Keep the wiki current" (check docs/wiki has the new text)
links: [a-new-build-against-the-old-daemon]
modified: 2026-11-27
metadata:
  type: feedback
---

**What happened.** Edits to `~/soup/wiki` take some seconds to reach the
`wiki` anchor. `scripts/snapshot-wiki.sh` run straight after an edit
succeeded with the old content (its retry loop only retries failures),
and a commit went out with a stale `docs/wiki`, which needed a follow-up
commit.

**The rule.** After snapshotting, grep `docs/wiki` for a phrase just
added. If it's missing, wait about 30 s and snapshot again.
