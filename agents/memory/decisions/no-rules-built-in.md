---
name: no-rules-built-in
description: "Since 0.18.7 no `.souprules` rule is built into hk: a new soup's first commit at its top writes `rules::FIRST` into `~/soup/.souprules`, heeded as if there till then (0.18.8), and from then on that file is all there is"
kind: decision
date: 2026-12-21
status: accepted
links: [homeostasis-over-hyperparameters, fewer-moving-parts, extractors-at-import-and-by-hand]
metadata:
  type: project
---

The user, having written the built-in rules into their root `.souprules`
"for clarity": "given how application-specific they are, should we remove
those and leave them as part of the root souprules?" Proposed: remove them,
and have a new soup start with them written in. The user: "Yes go ahead".

So `Rules::defaults()` is gone; `rules::FIRST` is only what's written.

- **Where it's written:** `Catalog::first_rules`, from `import_overlay_if`,
  when the root anchor is committed with no value ever (`anchor_shown` and
  `overlay_base` both none) and its work directory has no `.souprules`. The
  root gets its first value no other usual way: another device's value
  arriving first means `now` is some, so nothing's written over it.
- **What it costs:** nothing before the first commit, since 0.18.8. The
  user asked whether the built-ins could be "loading whatever the default
  .souprules file is": while the root anchor has never had a value, the
  mount's `rules_at` and `Catalog::watch_rules` read `FIRST` as if it
  were the top's file. Once the root has a value (from any device) only
  the file counts. It's not done at "creation", since a repo has no such
  moment: keys are made when first needed, and a machine about to `hk node
  join` looks like a new soup till it joins. A
  second device committing at the top before the first's root arrives
  writes the same bytes, so the merge has nothing to resolve unless one side
  changed the file meanwhile.
- **Tests that leaned on the built-ins** now set the root's rules to
  `FIRST` (`first_rules` in mount tests, `root_with_chunkers`).
