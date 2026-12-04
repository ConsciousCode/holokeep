Holokeep can store git repositories natively. Each git object goes into the soup as
one `git-raw` block, named by git's own SHA-1 hash. As a result, a commit, tree or
file is the same thing in the soup as in git, under the same name, and two clones of
a repository consist of the same blocks.

## The codec

A **codec** says how to read a block. A `git-raw` block (codec `0x78`, with a
`sha1` multihash, `0x11`) contains a git object's bytes, uncompressed and including
the header:

```
<type> <size>\0<content>
```

Here `<type>` is `commit`, `tree`, `blob` (a file's contents) or `tag`, and
`<size>` is the length of the content in decimal. The SHA-1 of these bytes is the
object's git name. So the block's CID follows from the git name alone: it's the bytes
`01 78 11 14` followed by the SHA-1, written in base32 (`baf4bcf…`). Putting the
same block into Kubo (`ipfs block put --cid-codec git-raw --mhtype sha1`) gives the
same CID.

A block's links are read the way go-ipld-git (the Go library for this) reads them:

| Object | Links |
|---|---|
| blob | none |
| tree | the object of each entry, in order, including a submodule's commit (mode `160000`) |
| commit | its `tree`, each `parent`, and the `object` of each `mergetag` |
| tag | its `object` |

Because every block's links are known, a repository's objects are kept, fetched,
replicated and collected like any other DAG (graph of linked blocks). For example,
keeping a commit keeps its whole history.

A submodule's commit is a link to an object in a different repository, so it's
usually not present. Also note that Kubo's own decoder (go-ipld-git) only reads
OpenPGP signatures in commits and tags. A commit signed with SSH fails to decode in
Kubo, although Holokeep reads its links like any other's.

## Importing

`hk git import [<repository>]` reads every object in a repository, which may be a
working tree, its `.git` directory, or a bare repository:

- Loose objects (stored one per file) are decompressed.
- Packs (files holding many objects, some stored as deltas, that is, as differences
  from other objects) are read entry by entry. Each delta is applied to its base,
  whether the base is identified by offset or by SHA-1, and whether the base is in
  the pack or already in the soup.

Each object is checked against its name. The command then keeps whatever each ref
names (refs in `refs/` and `packed-refs`, and `HEAD`), with one keep per distinct
object, and prints each ref's CID and name. With `--no-keep`, nothing is kept.

Some objects may be linked to but not present, such as a submodule's commits. The
import doesn't wait for them; it says how many there were, and the keeps hold them
too, should they ever arrive.

## Storage

An object that a pack stores as a delta is stored by Holokeep as that same delta, in
the [[Storage#Deltas|delta store]]. So the objects take up about as much room as they
do in the pack. For example, the ripgrep project's pack is 5.8 MiB and holds 130 MiB
of objects; in Holokeep they're 5.8 MiB of database rows, within 0.5% of the pack's
size. The total on disk is 11.6 MB, compared with 6.5 MB for git (pack, index and
reverse index). The difference is mostly the index of links between blocks, which git
doesn't keep, plus unused space within SQLite's pages. To anything reading them, the
blocks are still whole objects, and they're sent whole between nodes.

Objects that arrive whole, either loose or from another node, are converted to deltas
afterwards:

- Each commit that's new to a catalog (the node's index) has its tree compared with
  its parents' trees, path by path.
- Wherever a parent has something different from the commit, the parent's version
  (tree or blob) is stored as a delta on the commit's version. So the newest version
  of each path is stored whole.
- If a commit's parents, or the objects being compared, aren't here yet, the commit
  waits. It's examined again once git objects stop arriving, at most eight times.

`hk git import` does this as it finishes. The [[Mesh|mesh]] daemon does it on its
periodic announce tick, when no git objects arrived during the previous one.
Ripgrep's 14,184 objects, imported as loose objects, take 3.9 MB of rows. That's
smaller than git's own pack, because a file's later version makes a better delta base
than what git finds by searching a window of similar objects.

Not yet implemented:

- viewing `.git` through [[Mount|hk mount]] as `git-raw` blocks (objects written
  there are stored as files, like anything else);
- exporting objects back into a repository; and
- the `same` claim connecting a blob to the UnixFS file with the same bytes.

Source: `src/git.rs`, `src/git/pack.rs`, `src/main.rs` (`git_import`), `src/store/delta.rs`, `scripts/git-compare.sh`.
