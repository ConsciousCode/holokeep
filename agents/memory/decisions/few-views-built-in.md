---
name: few-views-built-in
description: Only zip, tar and gzip are views built into hk; any more (bzip2, xz, zstd) are to be WASM programs, so hk doesn't grow by each (the user, 2026-12-19)
metadata:
  type: project
---

Asked whether to add bzip2, xz and zstd as views or make views work outside the mount
first, the user said: "make it work outside first, I wonder about the efficacy of adding a
bunch more views if we'll eventually put them in wasm. Intuitively, avoiding code bloat?"

**Why:** each built-in view is code, a dependency and a parser of untrusted bytes in every
`hk`, for formats few files are in. In WASM it's in the soup, and shut in.

**How to apply:** don't add a built-in view without asking. The three there are so common
that they stay native, and their tests are what a WASM interface can be judged by: one that
gives a file (gzip), one that gives a tree (zip), one that goes through another first (tar).
See [[built-in-views-are-late-bound]] and [[wasm-compiled-once]].
