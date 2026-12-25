---
name: job-tags-are-unreviewed-till-looked-over
description: "What an --each job makes of a file is said of it as claims (attributes hk.<job>.<name>, and tags), not as a new 'entry' block; a model's tags are real tags mixed with the user's, plus `unreviewed` till the user takes it away; entries wait for memoria's first memory"
kind: decision
date: 2026-12-24
status: accepted
links: [jobs-wasm-first-llm-as-host, hk-ask-answers-are-kept, fewer-moving-parts]
metadata:
  type: project
---

I'd proposed "entries" (a signed block `{text, about, by, at}`) with the tag
job's summaries as their first use. Looking at what was there, an `Attr`
claim already says something of a file's contents, follows it through
edits, is found by `hk find`, and names under `hk.` are for what a machine
worked out: a summary is an attribute. The user chose attributes, with
entries left for what isn't about one file (memories, journal entries),
till memoria writes one.

On a model's tags, asked whether to keep them as an attribute only, or as
real tags prefixed or plain, the user said: "What do you think about having
a specific ai-gen or autogen (or something else) tag alongside intermixed
real tags? Then if I ever review it I can remove that tag as an indication
that they're approved". The marker is `unreviewed` (what taking it away
means, and `tags/unreviewed/` is the queue).

How it holds (0.22.4, `job::standing::each`):
- `attrs.toml` in a file's out → `hk.<standing job>.<name>`; `tags` → tags.
- First tagged: `unreviewed` too. While it's there, the job swaps the tags
  it gave for new ones, never re-gives one taken away; once it's gone, the
  file's tags are left alone.
- What the job gave is `job.<name>.tags`, not `hk.`, so it's carried with
  the tags when the file's saved, and a tag the user had first is never the
  job's to take back.

Guard: `what_a_note_is_tagged_is_said_of_it_and_marked_unreviewed_till_someone_takes_that_away`.
