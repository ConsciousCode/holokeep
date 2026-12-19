A [[Blocks and CIDs#Codecs|codec]] decodes one block into a value. What the
block *means* may take more than that. A UnixFS file is bytes spread over a tree
of blocks, and a big directory is one map kept in many. A **view** is a block
read as what it means, through a **lens**, which says how. (IPLD calls the code
of a lens an *advanced data layout*, or ADL. Holokeep's views follow
go-unixfsnode, which reads UnixFS for Kubo.)

## Lenses

| Lens | Reads | As |
|---|---|---|
| `data` | raw, dag-pb, dag-cbor and dag-json blocks | What the codec says: a raw block is its bytes |
| `unixfs` | raw and dag-pb blocks | A file is its bytes. A directory is a map from each name to a link, whether it's one block or sharded. A symlink is its target, as text |

Lenses are built in, so far. One whose code comes from the soup, as WASM, and
blocks that say which lens to read another by, are not yet implemented.

`data` reads a dag-pb block as the dag-pb specification lays it out: a map of
`Links`, a list whose entries each have a `Hash`, and a `Name` and `Tsize` if they
say them, and `Data`, if it has any. So one value in dag-pb, dag-cbor and dag-json
is the [[Claims#Same|same]] through it. A link whose name isn't UTF-8 can't be
read this way, as the data model's names are text.

## What a view is

A view is one of three things:

- a **value** that's all here;
- **bytes**, which say their size, and are read from any offset; or
- a **map**, which is asked for one key, or for all of it. Its keys are bytes, as
  a file's name needn't be text.

Bytes and maps get only what they're asked for:

- Reading part of a file fetches the blocks that part is in, and those on the way
  to them.
- Looking up one name in a sharded directory fetches only the shards that the
  name's hash leads through, rather than all of them. This needs the shard to be
  hashed with murmur3 and to have at most 256 buckets, as Kubo's are; any other
  is looked through whole.

A lens is given blocks by their CIDs, and isn't told where they come from. If a
block can't be had, the read fails. As blocks never change, the same read can be
made again once the block is here, and gives what it would have given.

## Walking

`hk dag get` prints what a block says, as dag-json, or what's at a path from it:

```
hk dag get <cid>                        # the block's value
hk dag get <cid> Links/0/Name           # part of it
hk dag get --as unixfs <cid> a/b        # through a lens: a directory's names
```

- A path is names in maps and places in lists, separated by `/`. The first place is
  0.
- A link on the way is followed, and so is one at the end.
- A block that the lens has no reading of is read by its codec instead. So with
  `--as unixfs`, a path can go through a directory to a dag-cbor file, and on into
  what that says.
- Blocks that aren't here are fetched through the running node, only as the path
  reaches them.
- Without a path, the output is what `ipfs dag get` prints. Paths differ: Kubo's go by a
  directory's names even though it prints the block's `Links` and `Data`, while here both
  go by the lens.
- More than 1 MiB of bytes is refused, as dag-json would have it all on one line.
  `hk cat` writes a file out as it is.

## Views of what's in a file

Some files hold others. A view of one goes on top of the file's bytes, wherever they
come from, and what it finds is bytes as well, so views can go through one another.
In the [[Mount#What's inside a file: name@zip|mount]] they're `name@<view>/`, and
`name@/` lists those that look likely, by what files they read begin with. There are
three: `zip`, `tar` and `gzip`. These three
are built in, for being so common; more are to be WASM programs instead, so that `hk`
doesn't grow by each.

Commands take the same paths, mounted or not (since 0.15.8):

```sh
hk fs ls photos.zip@zip/2019            # the names in it
hk fs stat photos.zip@zip/2019/a.jpg    # its kind, size and mtime, and the file it's read from
hk cat src.tar.gz@tar/src/main.c
hk get src.tar.gz@tar/src               # written out as `src`
hk cat cid/<cid>@gzip                   # of any contents, by CID
```

- Only the parts of the file that are read are fetched, where `hk cat` of a whole file
  fetches all of it first.
- A view linked by `hk view` is followed if it's named or on the way. One in a
  directory that `hk get` writes out is written as a symlink.
- What's in a view has no CID, so it can't be tagged, kept or shared, or named to
  `hk dag get` or `hk same`. `hk get` it and `hk add` that for one.

### Zips

- Listing a zip reads only its end, and a member only the part of the file it's in.
  So a zip on another machine can be looked through without fetching it all.
- Members that are stored or deflated can be read, which is nearly all. Others
  (bzip2, LZMA, zstd, encrypted) are listed, and reading one fails with
  "Operation not supported".
- A deflated member can only be inflated from its start. Reading one in order is
  fast. Going back begins at the last of some points kept on the way, at most 64 of
  them, rather than at the start (since 0.15.7).
- A deflated member's checksum is checked when its end is read. A stored one's isn't,
  as its bytes are part of a block, which is checked by its CID.
- Modes and symlinks are shown if the zip says them, without write, setuid or
  setgid.
- A member's mtime is in UTC if the zip says it so, as Unix's `zip` does. The older
  form doesn't say its time zone, and is taken as UTC, so that it's the same on every
  machine. `unzip` takes it as local time, so the two can differ by some hours.
- Left out are names that would lead outside the zip (with `..`), and those too long
  for Linux. Of two members with the same name, the later is shown.
- A zip with over 1,048,576 names, or 128 MiB of them, isn't opened.

### Tars

- **A gzipped tar is opened as a tar**: `src.tar.gz@tar` is the same as
  `src.tar.gz@gzip@tar`, as `tar xf` does it. Tars packed any other way (bzip2, xz,
  zstd) can't be opened yet.
- A tar has no list of what's in it, so listing one reads every header in it. In a
  plain tar, what's between them is skipped. A gzipped one has to be inflated whole,
  and so fetched whole, the first time it's opened: about a second for each 250 MB that's
  in it. The list is then kept while the mount runs.
- The old format, POSIX's (ustar and pax) and GNU's are read, with long names, sizes
  and times. A tar is only opened if its first header's checksum is right.
- A hard link is the file it links to. One to a file that isn't before it in the tar is
  left out, as are devices and pipes.
- A file stored without its holes (a sparse file) is listed, and reading it fails with
  "Operation not supported".
- Names are treated as in a zip, and there may be as many.

### Gzip

- What's in it is one file, so `name@gzip` is a file. Several run together, as `cat`
  makes them, are one file too. Anything after the last is ignored, as `gzip` does.
- Gzip doesn't say how long what's in it is, so it's inflated whole the first time its
  size is asked for, as `ls -l` does.
- Its mtime is what the header says, if it says one.
- Each checksum is checked when that part's end is read.

Source: `src/view.rs`, `src/view/zip.rs`, `src/view/tar.rs`, `src/view/gzip.rs`, `src/view/inflate.rs`, `src/view/tree.rs`, `src/mount/views.rs`, `src/model.rs` (`decode`), `src/pb.rs` (`to_ipld`), `src/export.rs` (`find`).
