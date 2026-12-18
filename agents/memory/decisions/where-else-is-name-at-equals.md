---
name: where-else-is-name-at-equals
description: "`name@=/` in the mount: a flat folder of symlinks to every place a name's block is, named by basename with ~marks; `cid/<short>` and `anchors/<short>` link to the full CID; an index of CID ends waits for the next schema change (2026-12-17)"
metadata:
  type: decision
---

The user asked for the climb behind `hk lost ls` to be usable in the
mount, to find a file's backrefs as paths, and rejected listing anything
but versions in `name@@/` ("so `wc -l` works"). Sigils weighed: `<` is a
shell redirect; `@^` (as git's parent) clashes with zsh's `extendedglob`,
and since `@@` follows ClearCase, not git, the user chose `@=` ("`name@=/`
works really well").

**Flat, not a tree.** I first proposed a tree of the paths, trimmed to the
copies. The user: "The tree view comes off as somewhat clunky and even
backwards … you get a subtree where you still have to search for the
answer … we're directly linking to a name so it could just be the
basename + the deduplication of tags." So each entry is the place's own
name, the one now (then mounted, then first by path) keeping it, others
with `~` and a mark of where they point (not of the block, as in `tags/`:
here every entry is the same block).

**Older versions included**, linked through `@@/`: "because they would
have a `@@` in the path they can be easily checked with `file name@=/*`".

**Unrooted things count.** "holokeep is non-hierarchical at its base, so
it shouldn't be necessary for everything to be rooted to climb backrefs":
an unmounted anchor's places are under `anchors/`, a kept loose folder's
under `cid/`. Not an unkept one: on the user's repo one Downloads folder
had 197 such tops, old history whose sets were gone.

**Short names in the mount.** "`cid/<short> -> cid/<long>` is a GREAT
idea!" Looking one up scans every hash; the user: "I would make it an
indexed column because that could get brutal between sequential
independent lookups … We can defer it to the next schema change."

**What a change could break:** `@=` is never listed and only looked up
where no file has the name, as `@@` is. The links are relative, so they
work wherever the soup is mounted.
