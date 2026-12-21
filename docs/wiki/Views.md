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
`name@/` lists those that look likely, by what files they read begin with. Three
are built in, for being so common: `zip`, `tar` and `gzip`. Any more are
[[#Programs: views in WASM|WASM programs]], so that `hk` doesn't grow by each.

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
  `src.tar.gz@gzip@tar`, as `tar xf` does it. Since
  0.18.0 one packed some other way goes through whichever of the soup's
  [[#Programs: views in WASM|programs]] says it opens files that begin so: with `bz2`, `xz`
  and `zstd` in `views/`, `src.tar.xz@tar` is the same as `src.tar.xz@xz@tar`.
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

### Programs: views in WASM

Any other view is a WASM program kept in the soup (since 0.16.0). One copied to `views/`
at the soup's top is a view by its name, on every machine the soup is on:

```sh
cp views/*.wasm ~/soup/views/           # from holokeep's repo: bz2, xz and zstd
less server.log.bz2@bz2
ls src.tar.bz2@tar/                     # `tar` goes through it by itself
hk view bz2 server.log.bz2 server.log   # linked by the program's CID
```

- **What a name means**: a view built in, or a program's CID, or `views/<name>.wasm`,
  in that order. So nothing in `views/` can stand in for `zip`, `tar` or `gzip`. The
  soup's `views/` is the only place looked in, so whoever may write to it says what its
  names mean.
- **A linked one is named by its CID**, so it's kept and copied with the link, and stays
  the program it was whatever becomes of `views/`.
- **All it's given is the file's bytes.** It has no clock, network, names or CIDs. Where
  it wants bytes it's stopped, and gone on with once they're here.
- **What it may use is bounded**: 128 MiB of memory, and how much it runs, which grows
  with how much of the file it reads. One that never ends is stopped within some 20
  seconds, or longer for a long file. Any limit met, or anything else going wrong, is an
  error, and never a shorter file.
- The same limit can refuse a file that's honest but packed thousands of times smaller
  than it is: many gigabytes of zeros, say.
- Listing a tree may run as long again, and each read of a file that's read from anywhere
  some 1.5 seconds.
- It's interpreted at first, so that it starts at once. Since 0.18.1 it's compiled in the
  background as it's loaded, which takes a tenth to a quarter of a second, and what's being
  read goes on compiled from where it was, some 4 times as fast.
  That's still somewhat slower than the same code built in.
- What it compiles to is kept in `~/.cache/holokeep/views` (or under `$XDG_CACHE_HOME`), for the
  64 programs used latest, so it's compiled once on each machine, until an update of `hk`
  changes the compiler. It can be deleted at any time. It's never shared: it's run without
  being checked again, so `hk` only loads what's in a directory that's yours and that nobody
  else can write to.

There are three so far. Each opens what a command packs as one file, of as many parts as
were run together, and checks the sums it has:

| Program | Opens | MB a second, interpreted and compiled | Its size | Read from the middle |
|---|---|---|---|---|
| `bz2` | `.bz2` | about 10, 33 | known once it's all unpacked | from points kept on the way |
| `xz` (since 0.17.2) | `.xz` | about 25, 95 | known at once, from the index at its end | from any block, if it has several, as `xz -T0` makes of a file over some 24 MB |
| `zstd` (since 0.17.2) | `.zst` | about 140, 370 | known without unpacking, if zstd was given a file rather than a pipe | from any frame, if it's in the seekable format (`t2sz` makes tars so) |

- `xz` and `zstd` files that aren't so made are read from points kept on the way, as bzip2's
  are. A point is a copy of the program's memory, so one that takes over 32 MB, as `xz -9`'s does,
  has none, and going back in it begins again.
- What was packed to look further back than memory allows isn't opened: zstd's over 64 MiB, as
  `zstd --long` from a pipe makes, and xz's over 64 MiB, which only an option of its own makes. `zstd -19`, `--ultra -22` of a file under
  64 MiB and `xz -9` are fine.
- Zstd files that need a dictionary can't be opened, nor can `.lzma` or `.lz` files.

A program may say where a file's cut into leaves as it's imported, rather than what's in it: a
*chunker*, kept in `chunkers/` instead (see [[Importing#Chunkers: cutting where a program says]]).

### Writing a view

`views/bz2/` in holokeep's repo is one to start from, and `scripts/build-views.sh` builds
each. `views/hk.rs` is what `xz` and `zstd` share, for any file made of parts that can be unpacked
apart. `tests/views/zip/` is one that gives a directory, which tests compare with the zip
view that's built in. A view gives one file, or a tree of files and directories (since
0.17.0), and each file is either made in order or read from anywhere.

A custom section called `hk-view` says what it is, read without running any of it:

```toml
interface = 1
gives = "file"                          # or "tree"
resumes = true                          # see below; false if not said
begins = [{ at = 0, hex = "425a68" }]   # what `name@/` suggests it by
```

It may import these, from `hk`:

| Function | What it does |
|---|---|
| `size() -> i64` | how long the file is |
| `read(at: i64, into: i32, len: i32) -> i32` | puts bytes of the file in memory, and says how many: fewer only at its end |
| `fail(text: i32, len: i32)` | ends it, as an error saying this |

It exports `memory` and these:

| Function | What it says |
|---|---|
| `open() -> i32` | 0 if the file's none it reads. Else how the one file it gives is read: 1 in order, 2 from anywhere. For a tree, either |
| `next() -> i64` | for a file made in order, its next piece. A length of 0 is the end |
| `length() -> i64` | for one file read from anywhere, how long it is. One made in order may have it too (since 0.17.2), and say -1 where it can't tell: without it, the file's all made once to know |
| `give(at: i64, len: i32) -> i64` | for a file read from anywhere, bytes of it from `at`: up to `len`, and at least one. It's asked again for the rest, and never for what's past the end |
| `list() -> i64` | for a tree, the next of its entries, one or more. A length of 0 is the end |
| `pick(id: i64)` | for a tree, which of its files `next` or `give` is to give |

A piece of memory is said as one number: where it is in the high 32 bits, and how long in
the low. `open` is called first whenever a program's started, and `pick` right after it,
before any of a file in a tree is read. A program may be started anew for each file, so
`pick` can't count on `list` having run.

Each entry of a list is these, one after another, with numbers little-endian:

| Bytes | What they say |
|---|---|
| 1 | `f` a file, `d` a directory, `l` a symlink, whose contents are its target |
| 1 | how it's read: 1 in order, 2 from anywhere (ignored for a directory) |
| 2 | its permissions, or 0xffff for none said |
| 4 | its mtime's nanoseconds, or 0xffffffff for no mtime |
| 8 | its mtime in seconds since 1970 |
| 8 | its size, which what's given must come to |
| 8 | its number, for `pick`: whatever finds it again, such as where it is in the file |
| 4 | how long its path is |
| | its path, `/` between names |

Entries come in any order, and a directory needs none of its own. `hk` makes the tree of
them, as it does for the views built in: names that would lead out of it are left out, and
of two at one path it's the later.

`resumes` says that between calls all there is of it is its memory. Then hk keeps copies
of that memory along the way, and puts one back to read from earlier, rather than run it
again from the start. It's so of Rust and C, unless a program keeps globals of its own
outside its memory. Saying it where it isn't so gives wrong bytes.

Source: `src/view.rs`, `src/view/zip.rs`, `src/view/tar.rs`, `src/view/gzip.rs`, `src/view/inflate.rs`, `src/view/pieces.rs`, `src/view/tree.rs`, `src/view/wasm.rs`, `src/fs/viewed.rs`, `views/`, `src/mount/views.rs`, `src/model.rs` (`decode`), `src/pb.rs` (`to_ipld`), `src/export.rs` (`find`).
