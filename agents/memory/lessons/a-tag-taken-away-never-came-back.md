---
name: a-tag-taken-away-never-came-back
description: "until 0.13.0 a tag removed once could never be given again, silently: a tomb is permanent and a tag claim had no counter, as keeps do; any claim that can be said again after a tomb needs one, or a prev"
kind: lesson
date: 2026-12-18
links: [said-of-contents-and-carried, claims-are-collected]
metadata:
  type: project
---

`hk tag rm` then `hk tag add` printed a claim and did nothing: equal claims
are one block, and the first was tombed for good. Keeps, `public` and `name`
claims had an `n` for this from the start; groups were overlooked for six
weeks. It was found only when carrying tags would have hit it each time a
file went back to what it was.

**Guard:** `a_tag_taken_away_can_be_given_again`, and the repo fixture tags
something, untags it and tags it again.
