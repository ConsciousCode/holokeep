---
name: jobs-wasm-first-llm-as-host
description: "Jobs run WASM/WASI first; they're for memoria's ACTs, which may be triggered, long-lived, pure or call a model, so all four shape them; a model is a host function treated as pure (at T=0), not network access"
kind: decision
date: 2026-12-21
status: accepted
links: [wasm-compiled-once, derive-is-of-what-it-was, a-derive-is-signed-of-one-file-read, extractors-at-import-and-by-hand, no-silent-privilege]
metadata:
  type: project
---

Asked what a job runs first, the user chose WASM/WASI (sandboxed, handed only
its inputs, so a run is known and can be cached), native commands later.

Asked what memoria's ACTs need of a job, all four: run on a trigger,
long-lived and attachable, pure and cached, and calling a model. In their
words: "ACTs are deliberately under-specified, they're meant to be sort of
\"lobes of a brain\" to allow flexibility with how they translate between
inner experience and I/O. Some may run on a trigger, others something like a
/goal loop, some may only need to run once (eg interpreting/tagging a file),
and while ACTs don't have to include an LLM, a lot of them will. Recall that
in the memoria framing, LLMs are executors of subsets of the total being
which is what lets them be asynchronous while building a unified continuous
experience. I would encourage LLM usage to be abstracted to a native
function provided by the host treated \"as if\" it were pure (or maybe only
pure for T=0) so they don't need network access when all they really need
is the LLM. That might pull in the wasm component model and worlds, too."

So:
- **A model is a host function**, not a socket: a job asks the host, which
  holds the keys and the network. What a job may do is what it's handed.
- **Treated as pure**: an answer is cached by what was asked (and the
  model), so a rerun of the same job gets the same answer, at least at T=0.
- **Extractors and chunkers are the first jobs**: pure functions of bytes,
  already run at import and by hand.
