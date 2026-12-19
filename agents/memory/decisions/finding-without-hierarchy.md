---
name: finding-without-hierarchy
description: "the plan for finding things beyond tags (2026-12-09): cp linking by CID, ClearCase-style name@@ versions, tag queries with , + - (sum of products), ext: tags at import, collections as folders of whatever is tagged collections, explicit derived views over inferred types; in that order"
kind: decision
date: 2026-12-09
status: accepted
supersedes: []
links: [groups-beyond-the-mesh, fewer-moving-parts]
from: 2026-12-08-wiki-marks-and-split
metadata:
  type: project
---

**Decision.** In this order:

1. `cp` through the mount links by CID: the kernel's `copy_file_range`
   of a whole committed file becomes a name for the same block, as `ln`
   already does across anchors.
2. Previous versions as ClearCase's version-extended names: `name@@/`,
   looked up and never listed, entries by time and counting back
   (`@@/-1`). The user: "I like ClearCase's syntax". Built in 0.8.3 with
   entries named by UTC time; the user then (2026-12-09): "To avoid the
   issues with timezones, maybe the versions could be named by number?
   Then you can find them by `ls -l name@@/` which will automatically
   format to the local timezone", padded with 0s to sort, any integer
   accepted on lookup (0.8.4). Maybe later more under `@@` (metadata),
   which may put versions under `v/`: "we can worry about that later".
   Mount points in an old tree stay as they are now: "I don't think
   there's a consistent way to make mount points show the version at a
   given time … It might be better to use something like views to more
   explicitly communicate user intent, and that would also be more honest
   because we could say 'what it looked like at time XYZ' which is subtly
   different from 'what it looked like at the time this root was
   snapshotted'."
3. Tag queries as names in `tags/`, looked up and never listed: `,` and,
   `+` or (sum of products), leading `-` not; a whole name that's a tag
   wins. Entries named readably, not by bare CID. A symlink to one is a
   saved search. The user: "That tag syntax is serviceable and I don't
   think there's a better one - mm, sum of product form? Maybe ,+-/."
   Names under a tag are per listing, "this is all heuristics anyway"
   (the user, 2026-12-09): of blocks that would share a name the one
   this node knew of first keeps it, so a newcomer renames nothing; the
   rest get `~` and the start of their hash; that mark, a CID or any
   directory's name finds a block listed or not. Not extra dirents for
   other names ("the risk of double-counting is too great"), nor name
   claims (they lead to a Perkeep-like object model), nor suffixing any
   name shared anywhere in the repo, which the user proposed: every
   edited file shares its name with its own old versions, and the links
   table can't tell those from other files without walking history.
4. Collections are folders: an anchor at the top of the soup filled with
   CID links is unique, named and versioned already; "which collections
   hold this" is a back-reference lookup, and `@name` puts one in a tag
   query. A group claim into an anchor would be a second place membership
   lives, so it waits until folders prove not enough. (Proposed to the
   user, who had asked how collections would be named without pasting
   CIDs.) The user, on where they live: "If it's in the top-level,
   that'll get cluttered pretty quickly. Instead, it might be a better
   idea to have a meta-collection ~/soup/collections (I don't think this
   even needs to be special-cased?) that @ pulls from." So `@name` is
   whatever `collections/name` is, an ordinary folder of the root
   anchor, found by its path and not by any special kind.
   Changed the same day, the user asking "is collections/ a special
   case insofar as @ searches for ~/soup/collections/*? I wonder if a
   better approach would be to use the collections tag you suggested
   earlier as a meta-collection and ~/soup/collections/ is just the mount
   point copied to the root": `@name` is a folder `name` of whatever is
   tagged `collections` (an anchor as it is now), mounted anywhere or
   not at all; several such add up. Under `tags/@name/`, files have the
   collection's names (agreed, the user: "I agree on the fix you
   mentioned before").
5. `ext:` tags at import, as "low hanging fruit to get *some* kind of
   tagging": a hint of the name the bytes came in under, since a CID has
   no name and `mv` keeps tags rather than making new ones. What's already
   in the soup would need "a single-use utility to scan what's already in
   there and add them but that can be done at any time" (the user,
   2026-12-09). The `/` in ",+-/" was only the path separator, no
   operator. A compressor's or backup's extension (`gz`, `bak`, a fixed
   built-in set, no setting) tags what it wraps too, `ext:.tar.gz` with
   `ext:.gz`; the user had asked about `.log.gz`, `.*.bak`, `.cpio.*`,
   granting "easily 99.9% will be .tar.*". The scan is a Python script on the side, maybe
   reading SQLite directly: "anyone using this after me won't need it".
   MIME types, later, for discussion: "a revisable best first
   (*non-exclusive*) guess. It isn't authoritative, meant more for
   finding data across the hoard with coarse filters", as both
   `mimetype:type/*` and `mimetype:type/subtype` (json being text/plain
   and application/json both); sniffing "should only go as far as `file`
   does, so some `magic` and if it doesn't know it just doesn't tag".
   Since 0.13.3 both are given to what's made, renamed or changed in the
   mount or a watched folder, not only by `hk add`: the user had unzipped
   files and found no tags. "It might be a good idea for dirent mutations to
   check if an extension should be added and newly created files are sniffed
   with `file`" (2026-12-18). A rename keeps the old name's `ext:`; new
   contents get a new type and not the old one's. It's done after the
   commit, so `file` never runs while the catalog is held for writing.
6. Bind mounts of subpaths, then 9P servers in `machines/*/root`.
   Bind mounts shelved (2026-12-09): a symlink to a path in an anchor
   "persists in the DAG, so it's slightly different from a bind mount
   which is ephemeral on top of the VFS", and Linux's recursive binds
   "definitely can't be done with anchors. But it's pretty rare that I
   find myself wanting something like that" (the user): "shelving this
   idea indefinitely unless or until there's a compelling reason".

**Why not inferred types.** The user's earlier "platonix" put metadata
and structure in the VFS as directory-like constructs, and "caved under
its own weight because introspection required it to know the file type
and infer the intent of the user (since file types aren't mutually
exclusive - is json text/plain or application/json?) - we can do that
instead with explicit derived views."
