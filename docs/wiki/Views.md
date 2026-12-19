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

Source: `src/view.rs`, `src/model.rs` (`decode`), `src/pb.rs` (`to_ipld`), `src/export.rs` (`find`).
