---
name: recall-is-pushed
description: "bringing up related things unasked (2026-12-18): input is what's being worked on, output about three things with reasons; a trial on the user's past messages found word matching does nearly as well as six embedding models, and the two together a little better; tried on these notes by the hook recall.py, which shows only what stands out; atime isn't a cue"
kind: decision
date: 2026-12-18
status: proposed
links: [finding-without-hierarchy, said-of-contents-and-carried, homeostasis-over-hyperparameters]
metadata:
  type: project
---

The user: "a filesystem is inherently pull-based, but harnesses and memory
are push-based. I think about something, and unprompted things related to
that show up." And: "what about a semantic graph? top-k NN where from any
node you can look at things related to it, then you could triangulate in
semantic-space". Later: "I'd encourage looking at asymmetric embedding
models".

**The shape proposed.** What goes in is what's being worked on now, not a
question. What comes out is about three things, each with why. There are
several kinds of link (meaning, time, explicit links, tags and source, and
`derive` once there is one), and neighbours are worked out when asked: only
vectors would be kept, by CID and model.

**Atime is no cue.** "I'm more than willing to discard atime"; "lots of data
is meant to stay dusty until 50 years later" (the user).

**The trial.** The user's past messages, each against `agents/` and the wiki
as they stood in git at the time; right is what was opened or cited in that
turn. Share of messages with a right one among the first three:

| | notes (66 messages) | wiki (108) |
|---|---|---|
| chance | 0.02 | 0.31 |
| words (BM25) | 0.39 | 0.68 |
| MiniLM, symmetric | 0.39 | 0.69 |
| GTE base, symmetric | 0.41 | 0.70 |
| BGE small, asymmetric | 0.38 | 0.62 |
| Arctic S, asymmetric | 0.41 | 0.69 |
| Arctic M, asymmetric | 0.47 | 0.64 |
| Nomic, asymmetric | 0.36 | 0.74 |
| MiniLM with words | 0.44 | 0.78 |
| GTE with words | 0.47 | 0.78 |

- No model alone is shown to beat words: each difference tested is within
  what chance could give. With words, MiniLM and GTE find 0.08 more of the
  right wiki pages (95% interval about 0.02 to 0.14); for notes the gain
  could be chance.
- Asymmetric models did no better as a group. Arctic needs its query
  prefix: without it, its notes score about halves.
- Of three notes shown, about one in six is right, so it must be quiet.
- The message about finding without hierarchy, where the note on it was
  missed, has that note first by words alone.

**What it can't say.** The turns were mostly mine, and I find notes by
searching for words, so "right" favours words. The notes share the messages'
vocabulary, as the user's old documents may not; models may do better there.

**Tried on these notes** (2026-12-18, the user: "Yes go ahead"):
`.claude/hooks/recall.py` goes through the notes and the wiki by words on each
message, and shows up to three. A match's score hardly says whether it's right;
how far it stands above the fourth best does. So only those scoring 1.3 times
the fourth are shown. Run on the trial's 125 messages, notes and wiki together,
it spoke on 61, and 35 of the 85 shown were right (41%; 43% and 39% in the two
halves), against 24% of all first threes. The 1.3 was picked on those same
messages, so expect a little less. A note is shown once in a session till a
compaction. What it showed is in `agents/primary/private/recalled.jsonl`: judge
it by what was opened after, once there are some weeks of it.

**Following links from what stands out** (2026-12-20; the user, on memoria's seeds and
bounded search: "Link search is a fantastic first test case"). On the same messages, the
neighbours of what's shown, both ways along `[[links]]` and `links:`, ranked by their own words:

| shown beside the seeds | right | messages with a right one (of 61) |
|---|---|---|
| nothing more | | 31 |
| the two nearest by links | 14 of 108 (13%) | 39 |
| the next two by words | 16 of 122 (13%) | 42 |

Links did no better than words. Half their picks were the same, and every right one words had
in their first six. These notes are densely linked and use the messages' own words, and "right"
favours words, so this says little of things that share no words (photos, old documents).
Memoria's links are of another kind too: a memory's parents, followed to understand it, not to
find more like it. That would be judged by whether a context makes sense, not by this.

**So, proposed:** words first, which need no model, then MiniLM beside them,
as good here as models several times slower.
