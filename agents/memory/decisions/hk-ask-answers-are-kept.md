---
name: hk-ask-answers-are-kept
description: "hk.ask keeps a model's first answer at every temperature, keyed by the request's CID (a conversation of linked blocks), with a nonce to ask again; answers are originals and signed testimony, lowest CID wins; the model asked is a role each node's config fills, what answered recorded beside; the endpoint is per node"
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

Settled the same day, on the user's word ("Yes, let's go with lowest wins.
Record all those decisions and then you can start"):

- **A conversation is linked blocks.** Each message is a dag-cbor block
  linking to the one before, so a conversation up to a message is that
  message's CID and shared starts are stored once. The request links to its
  last message; its CID, covering all of it through the links, is the key.
  The host follows the links and sends the whole conversation. The user's
  idea: "could we fake it with CIDs? Links are opaque to the JSON object
  model if we store as dag-cbor - so the server would receive the whole
  conversation and that's stored deduplicated."
- **Chaining is a later optimization**, "if we can assume comparable
  behavior": a node may remember which server-side response a message's CID
  matches, a hint of its own that changes nothing if dropped.
- **An answer is an original, not a cache.** It can't be worked out again,
  so trim and collection treat it like a file the user added, and it's kept
  as signed testimony: this node asked this and was answered this. The
  user: "storing the parameters to a known pure function and storing the
  result of an impure function, almost like substituting it by `const`...
  almost a checkpoint for some computation we lack enough insight to
  encode."
- **The model asked for is a role**, "whatever the executor node could use
  within the given parameters": the request names it and each node's config
  says what model plays it there. **What answered is recorded beside the
  answer**, outside the key: the model the reply names, a fingerprint or
  digest where there is one, the node, the time. In the user's words, "It
  won't be possible in general to be able to replay completions even a few
  years down the line... Even referencing the frontier lab model slugs isn't
  enough because they might be adjusting weights behind the scenes or adding
  filters."
- **Two answers to one question: the lowest CID wins.** Every machine picks
  the same one without a clock; the other stays as testimony.

Still open: whether the request is shaped as an Open Responses request (the
stateless part: no `store`, no `previous_response_id`, no tools the server
runs) and translated down to Chat Completions.
