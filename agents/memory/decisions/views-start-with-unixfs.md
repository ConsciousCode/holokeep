---
name: views-start-with-unixfs
description: "the first view is UnixFS over dag-pb, as in go-unixfsnode, not a zip's members (the user, 2026-12-19): it spans blocks, which is what a view's interface has to get right; a lens is given blocks by CID and never told where they are; read-only first, then importing, then jobs"
kind: decision
date: 2026-12-19
status: current
links: [wasm-compiled-once, ipld-canonical-model]
metadata:
  type: project
---

I'd proposed a zip's members as the first view. The user: "What would you think of
starting with dag-pb instead as in go-unixfsnode? Similar interface, it would need
to be Rust native anyway, and it sets up the machinery for more general ADLs/views."

They were right. A zip view only asks for bytes of one file, so it would have put
off the hard part, the user's own worry: a view across blocks, some on other
machines. And UnixFS has a reader already, to check a view against.

- `src/view.rs`: a lens reads a block as a value, or as bytes or a map that fetch
  only what they're asked for. It wraps `export`, rather than being a second reader.
- **A lens gets a `Fetch` and no more**, so one in WASM could be given the same.
- **`same` compares through any lens**, so a new one can be checked for nothing.
- dag-pb converts *to* the data model, not back: nothing writes it from there yet.

**Next**, in the user's order, read-only things first: `View {adl, target}` blocks,
views in the mount, a view inside a file's bytes (a zip), then lenses in WASM.
