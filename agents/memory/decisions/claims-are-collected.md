---
name: claims-are-collected
description: "retracted or about nothing left"
kind: decision
date: 2026-11-30
status: current
links: [collection, history-is-a-reference]
modified: 2026-11-30
metadata:
  type: project
---

**Decision.** A claim goes once a tomb that counts retracts it, or once
everything it's about is gone (not held, not referenced, not leased):
the user's first design, before "never collected" came in. An anchor is
gone once unreferenced, so its sets go with it once nothing keeps it.
Tombs and signatures go once what they target has. `device`, `name` and
`grant` claims never go, nor their tombs. A member answers `condemn` for
a claim by these rules, so it keeps a tomb while it holds what the tomb
retracts.

**Checked.** A dry run on a copy of ender's catalog found 3 of about
27,000 collectable: two sets of an unreferenced anchor, and a keep that
never counted.

**Not handled.** A member lacking a tomb can't say it holds what the
tomb retracts.
