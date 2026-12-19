---
name: derive-is-of-what-it-was
description: "`derive` claims (0.15.0): that targets were made from others, by what; said of contents and, unlike notes, not carried to what replaces them, so what's made from an older version is told as stale; it keeps no source and runs nothing"
kind: decision
date: 2026-12-18
status: accepted
links: [said-of-contents-and-carried, recall-is-pushed, a-tag-taken-away-never-came-back]
metadata:
  type: project
---

`{claim: "derive", target, from, by?, n?}`: the targets were made from all of
`from` together. The user had asked that a function from a CID to an object be
a *view*, "so we can go ahead with derive" for the link between two files.

- The README had planned `target` and `into Any`. `from` is a set of links, as
  one thing is made from several (a PDF from its text and pictures), and `by`
  says how. My choice; the user hadn't said either way.
- **Not carried over an edit**, where notes and tags are: the PDF is of the
  Markdown as it was. That's what lets `hk derive ls --stale` find what's out of
  date, with nothing to keep in step.
- **It keeps nothing.** Its sources are in a table of their own
  (`derive_from`), outside the views that say what refers to a block.
- **It runs nothing**: it isn't a build system.
- Nothing says it unasked. A command run by `hk derive run` does, by
  [[a-derive-is-signed-of-one-file-read]].
