---
name: wasm-compiled-once
description: "proposed by the user (2026-12-19), not soon: WASM programs in the soup compiled ahead of time on first run and cached by the program's CID; the cache must also be keyed by engine, settings and CPU, and only this machine's own output loaded, as compiled code is run as it is"
kind: decision
date: 2026-12-19
status: proposed
links: [derive-is-of-what-it-was, a-derive-is-signed-of-one-file-read, what-is-public]
metadata:
  type: project
---

The user: "wasm from the soup can be aot and cached as a `derive` (or equivalent
non-soup bookkeeping) on execution because the original binary is
content-addressed. You never have to revalidate or recompile provided it isn't
evicted!"

It holds, with two conditions:

- **The CID names the program, not what it compiles to.** That also depends on
  the engine's version, its settings, and the CPU and its features. All go in the
  key, so an engine upgrade is a miss, not a wrong answer.
- **Compiled code is trusted as much as the engine is.** WASM is checked and
  sandboxed as it's compiled; the output is run as it is (wasmtime's loading of it
  is `unsafe` for this). So loading one that came over the mesh is running the
  sender's native code, outside the sandbox. Only what this machine compiled, kept
  where only its owner writes.

So bookkeeping outside the soup fits better than a `derive`: it's of one machine,
made again at will, and no one else should use it. `words.db` is the pattern.

A `derive` does fit what a program *makes*: WASI hands it its files, so what it
read is known.

## What comes before it

The user (2026-12-19): "wasm jobs are probably preceded by more isolated uses
like configurable importing, and further back `view` (programmatic ADL?)". So:
views, then importing, then jobs. Later, parts of hk itself could become jobs run
now and then, and the rules of thumb for files copied in through the mount could
become WASM run on a hook.

- **Views first**, as they only read: a wrong one shows something wrong, and
  stores nothing.
- **The user's worry: a view whose blocks are on other nodes.** It must not see
  nodes at all. It asks the host for a block by CID, and the host fetches it or
  fails the read. As blocks never change, a run that stops at a missing block can
  be run again from the start once it's here, with the same result, so a view needs
  no way to be paused. It needs limits on time, memory and blocks asked for, and
  to say which blocks a range of bytes needs, or each read is a round trip.
- **Importing is where a mistake lasts**, as it decides CIDs. Kubo's layout stays
  the default, and what imported a file is said of it.
- **Hooks run after the commit**, as tagging does now, so a slow one can't hold
  up a save.

The user's other ideas of the same talk, and some of mine, are in `IDEAS.md`,
which isn't committed.
