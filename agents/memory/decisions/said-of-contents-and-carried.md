---
name: said-of-contents-and-carried
description: "notes and other attributes (`attr` claims, 0.13.0) are said of a file's contents under xattr names, and a commit copies them and tags to what replaced them; a write doesn't make an anchor; mtime will be an attr at import; derive (a link between files) is not view (a function); existence needs more than an inventory"
kind: decision
date: 2026-12-18
status: accepted
links: [finding-without-hierarchy, anchors, parents-are-name-at-caret, tag-names-percent-encoded]
metadata:
  type: project
---

From a talk on what hierarchy can't hold (2026-12-18). The user: "I use
hierarchy like a kind of mind palace so I know 'where' everything is …
Tags are tricky as a flywheel because I have so many files already and
don't need tags to find them". So: start with what's *said* of a file,
which pays as it's written, not with another way to find it.

**Decided, and built in 0.13.0.**

- `attr` claims, one name each, the name being an extended attribute's
  without `user.`: no mapping to keep (the user: "Would we need a mapping
  from common attrs to xattr though?"). `hk note` is `xdg.comment`, and a
  source `xdg.origin.url`.
- Said of contents, so copies share them. When an anchor's set, what was
  at each path has its attrs and tags copied to what's there now, each with
  `prev`, "a parallel hash chain" (the user). They think of it "in terms of
  (resource) forks as in HFS+ and NTFS": these are copy-on-write forks.
- **A write doesn't make a file an anchor**, which the user asked about: a
  mount point in an old tree shows what it is now, so a folder's `@@` would
  stop showing what its files were.
- A tag's old version gives it up unless it's still somewhere, or `tags/`
  would list a file once a save. A note's doesn't, as history.

- One claim for each attribute, where the README had planned a map of them in
  each (`attrs Map`). It's the user's "dictionaries of properties updated by
  sets and only updated shallow" (2026-12-10) all the same: saying one leaves
  the rest. Each has its own `prev`, so two machines saying *different*
  attributes at once never conflict; saying the same one, both stand, latest
  first, till it's said again after both. Nothing yet points out that they differ.
- `hk note` only says, its text one argument, and `hk attr ls|get` read (0.13.1).
  The user: an alias helps "because `xdg.comment` and `xdg.origin.url` aren't
  obvious". `--rm` stays on it for the same reason.
- `hk find` has no index (3 to 7 s on ender): "probably fine for now".

**Decided, not built.**

- The mtime as an `attr` at import, always: "it's easier to remove mtime
  than to recover it after an import, so we want to be conservative". Btime
  is the earliest mtime known. What says none shows as 1970: the mount's
  start "might give the wrong impression, especially for me since I restart
  so frequently".
- `Derive` is the link between two files, one made from the other; a *view*
  is a function from a CID to a new object. The user: "that should really
  be 'view' so we can go ahead with derive."

**Still being talked over.** Existence: "'I don't know that this
file/directory/collection even exists, so I don't know to look for it' …
Is it enough to just have an automatically derived inventory?" Ideas so
far: a map of fixed size at each level, and cues from what's being worked
on; agents' notes have the same problem and would be a small trial. Also
the `note` utility as claims, its SQL table rebuilt from them, which needs
"the claims since this point". A file dialog that searches, through
xdg-desktop-portal.

**When native IPLD beats a file:** it names other things here, which only
links keep; its parts are cited, tagged or retracted alone; several
machines change it at once; or pieces of it are wanted without the rest.
