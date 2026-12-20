---
name: wasm-view-interface
description: How WASM views are called (0.16.0) and what's planned for ones read from anywhere or giving a directory - 9P's verbs without its sessions; names from the soup's views/, after the built-in ones
metadata:
  type: project
---

The user asked of file-like views: "would they want to mirror 9P? bzip shouldn't depend on
that so you can start". Mine, told to them: 9P's verbs, not its sessions. Walking, stat,
reading at an offset and reading a directory fit a view that has an index. Fids, opens and
tags follow a server that changes, and a view of fixed bytes has nothing to follow: hk holds
the place. So there'd be two ways to give a file: `next`, for what's only made in order, which is
built, and a read at an offset, which isn't. Writing would differ most: it makes new contents.

**What a change could break:**
- `hk.read` stops the program and is answered out here (`call_resumable`), so nothing of the
  catalog's is lent to it. An engine that compiles needs the same shape: with wasmtime, its
  async calls.
- Going back puts a copy of its memory back, only if its section says `resumes`: globals
  that aren't exported can't be copied, and it would go on wrong without a word.
- Fuel isn't time: a loop of nothing burns 2.8 billion a second, bzip2 17 billion. The limits
  are set by the loop, and checked by bzip2 of zeros.
- A link's program counts as a link, in `links::links` and in `store::followed`: both, or
  it's copied and not kept, or the other way.
- Names in `views/` come after built-in ones, so none can stand in for `zip`.

See [[wasm-interpreted-first]], [[few-views-built-in]], [[built-in-views-are-late-bound]].
