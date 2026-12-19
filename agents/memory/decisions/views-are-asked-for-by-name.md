---
name: views-are-asked-for-by-name
description: "`name@zip/` opens a file by a view named, and `name@/` only suggests views with symlinks; no view is ever picked as what a file is (the user, 2026-12-19); `hk view` links one directly"
kind: decision
date: 2026-12-19
status: current
links: [built-in-views-are-late-bound, views-start-with-unixfs, where-else-is-name-at-equals]
metadata:
  type: project
---

I'd proposed `photos.zip@/`, opened by whatever view was detected. The user: it
"suffers from the problems I found with platonix: it necessarily assumes the
"canonical" view when there might be multiple valid views, and it relies on embedding
knowledge of inspection/detection. … `name@view/`? Then `@@` and `@^` almost look like
views with special names. It's much less automatic, but doesn't rely on "magic"."

- **`name@<view>/`** always tries, and isn't there if the view can't read the file.
- **`name@/`** is symlinks to `../name@<view>`, so each view has one path.
- **What's suggested is data, not code:** the bytes a view's files begin with. I'd said
  a tag query (`mime:application/zip`); but a `.docx`'s mime isn't a zip's, so that would
  need a list of every format that's a zip inside, while all of them begin `PK`.
- **A real name wins**, and an `@` with no known view after it is only a letter.

**`hk view <view> <file> <name>`** (0.15.6, [[built-in-views-are-late-bound]]), as the user "still feel[s] like linking views
directly should be possible, beyond even a symlink to the `name@view`". A view of the
block, kept by it, so the file can be deleted. Encoded in UnixFS as a symlink hk
recognises, as mount points are: the user is "ok with encoding them as symlinks in
unixfs, just one more tiny point in favor of "make unixfsv2 already"".
