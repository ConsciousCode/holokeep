---
name: hk-ask-answers-are-kept
description: "hk.ask keeps a model's first answer at every temperature, keyed by everything asked, with a nonce to ask again; the endpoint is per node, in the node config, never in the soup; hk speaks OpenAI-compatible APIs with no gateway of its own"
kind: decision
date: 2026-12-23
status: accepted
links: [jobs-wasm-first-llm-as-host, standing-jobs-stand-in-the-soup, no-silent-privilege]
metadata:
  type: project
---

Refines [[jobs-wasm-first-llm-as-host]], which said answers are cached "at
least at T=0". Temperature 0 isn't deterministic in practice: servers batch
requests, and a batch's size changes the floating-point sums. So an answer
is pure because it's kept, not because sampling was greedy.

The user's words (2026-12-23):

- On keeping: "I like the idea of keeping the first response at every
  temperature which would need to be keyed by parameters, but we probably
  want to have a way to force a re-ask as well. Maybe a nonce?"
- On the endpoint: "I think the endpoint "has" to go in the node config
  because it's pretty definitively per-node in a way that doesn't make sense
  in the soup. They could theoretically share, but that's kind of a lie by
  omission - they all nominally refer to "the same" server, but it's
  actually different servers with identical "locations", or else a
  potentially brittle shared network location."
- Earlier the same day: provider APIs are "probably just be some variation
  of OpenAI-compatible APIs", with virtual keys "or nothing at all since this
  is a trusted interface".

So:
- **The first answer is kept** at any temperature, keyed by the whole
  request (model, input, parameters, seed).
- **A nonce asks again**: part of the key, not sent to the model. A new
  nonce is a new question, so the old answer stays and what was derived from
  it isn't silently changed.
- **The endpoint and its key are in each node's config**; a job never sees
  either. A gateway with virtual keys is the user's choice in front of a
  node, not something hk knows about.

Still open (2026-12-23): whether the request jobs hand the host is shaped as
an Open Responses request (OpenAI's neutral spec, so far less served than
Chat Completions) and translated down; where kept answers live so that every
machine running a job reads the same one; and how a model's name is tied to
the same weights on every node, the same lie by omission the endpoint would
be.
