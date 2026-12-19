---
name: a-batch-s-claims-dont-count-yet
description: "in a catalog batch, as the mount commits in, claims are signed only as it ends, so a set or tag just put isn't seen by anything asked within it; sign_batch first. Test what runs at a commit through the mount, not only through set_anchor"
kind: lesson
date: 2026-12-18
links: [said-of-contents-and-carried, grants-arrive-late]
metadata:
  type: project
---

Tags carried to a file's new contents stayed on the old ones too, so `tags/`
listed the file twice. Whether the old contents are still in the soup was
asked just after the new set was put, and in a batch that set isn't signed
yet, so the anchor still answered with its old value. The unit test set the
anchor outside a batch, where each claim is signed at once, and passed; the
mesh's `edits` failed every time.

**Guard:** `extended_attributes_are_said_of_a_files_contents` saves through
the mount and counts what's in `tags/`; the mesh's `edits` does as well.
`Catalog::carry` signs what's been said so far before it asks.
