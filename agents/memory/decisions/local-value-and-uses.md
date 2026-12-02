---
name: local-value-and-uses
description: "one fading `uses` count per leaf, also trim's order"
kind: decision
date: 2026-11-28
status: current
links: [copies-are-a-balance, fewer-moving-parts, public-pull-not-push]
modified: 2026-11-28
metadata:
  type: project
---

**Decision.** Local value `ℓ` is one `uses` table in the catalog's
database: a fading count per leaf, `ttl` its life, so it's in uses per
`ttl`, and a copy's worth is `+ ℓ` against cost with no rate to set.
Counted only in `impl Fetch for Catalog`, which the mesh's serving and
audits go through. Amino serving isn't a use, by the user's choice for
now.

**Why one table, not one per store.** The user worried about many
coupled tables.

**Details.** A row goes with the leaf's last copy (`forget_links`), never
kept to remember popularity: a block moved off can't have been that
popular for the space (the user's call). The same count, with `served`
added in the same units, orders what trim looks at first (the user's
choice, 2026-11-30). `recent.rs` was folded into it.
