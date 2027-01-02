This page describes how a node stores blocks on disk and indexes them.
Every block is named by its multihash (a hash of its bytes; see
[[Blocks and CIDs]]).

## Shape

Four terms describe how storage is organized.

- A **repo** is one node's share of the soup. By default it's the
  directory `~/.holokeep`, which holds `blocks.db` (a SQLite database),
  `shards/` (a flatfs directory, which keeps one file per block, or per file
  kept whole, each its owner's to read alone, mode 0400, as what's kept never
  changes), keys, and
  `work/` for the mount's overlays (its uncommitted writes; see [[Mount]]).
- A **volume** is a place where bytes are stored. It can be the repo's
  database, the repo's shards directory, or another drive or database added
  with `hk volume`. The configuration counts the repo's database and shards
  as one volume, `default`, with one capacity (see [[Configuration#Volumes]]). Each volume carries a random label inside itself (a
  database row, or a file named `VOLUME`), so any catalog that opens it
  recognizes it as the same volume.
- A **form** is the way a volume stores a block: UnixFS (IPFS file format)
  nodes as database rows, claims as rows, IPLD (structured data) as JSONB,
  plain raw bytes, or ranges of a file.
- The **catalog** is the node's index of its volumes. It records which
  volume holds each block and in which form
  (`blocks (block, volume, form)`), and every CID prefix (version and
  codec) that a block was stored under (`block_cids`).

If you know LVM (Linux's Logical Volume Manager), a volume is like a PV
(physical volume), a catalog like the VG (volume group), and the repository
like the LV (logical volume). Because blocks never change and don't depend
on where they are, moving a block just means copying it by its multihash
and updating the record of where it is.

## Interning

Within one database, multihashes are **interned**: the `multihashes` table
holds each multihash once, and everything else refers to it by an integer
ID. These IDs are local to the database. They never cross a trait boundary
(an interface between components in the code) or the network; multihashes
are what's exchanged.

Knowing a multihash doesn't mean having the block. A link to a block that
hasn't been fetched yet still gets an ID, so finding "what's linked but
missing" is an ordinary query.

## Placement

A *store* is the code that keeps blocks in one particular form. When a
block is put into a repo, it's offered to each store in the order below,
and the first store that accepts it keeps it.

A raw leaf (a block holding a file's data) first goes on whichever volume
space would cost least on, of those with a capacity stated (see
[[Replication as a Balance#Choosing a volume]]), and is offered to that
volume's stores in this order. Everything else stays in the repo's own
volumes.

1. **UnixFS** (tables `unixfs_nodes`, `unixfs_links`): dag-pb nodes (the
   encoding UnixFS uses) that this store can rebuild exactly. That means
   every link has a name and a size, and the fields are in the order Kubo
   (the reference IPFS implementation) writes them. The names in HAMT shards
   (pieces of a very large directory) are split into the bucket part and the
   entry name, so that the `unixfs_entries` view lists every directory the
   same way.
2. **[[Claims]]** (tables `claims`, `claim_targets`, and a table per claim
   type): claims in canonical form (the one standard encoding), stored as
   rows. Dissolved claims (those small enough to be held in their own CID)
   are stored with no multihash.
3. **IPLD** (table `ipld_blocks`): canonical dag-cbor and dag-json blocks
   (two structured data formats), stored as SQLite JSONB in dag-json form,
   so they can be queried where they are
   (`WHERE data ->> '$.name' = …`).
4. **Offsets** (table `offset_ranges`): raw leaves (the blocks holding a
   file's data) stored as ranges (blob, offset, length) of a whole file.
   The file is either kept in the shards or found where it already is on
   disk.
5. **Deltas** (table `delta_blocks`): [[Git|git objects]], versions of
   files that were written over through the [[Mount|mount]], and any block
   put together with a delta on a block that this store already keeps. See
   [[#Deltas]] below.
6. **Shards** (flatfs): anything over 64 KiB, and whole files. Each file is
   named by its multihash in upper-case base32 with no multibase prefix, and
   placed in a subdirectory by Kubo's flatfs scheme, `next-to-last/2` (the
   two characters before the last one). A directory made since 0.24 nests
   that subdirectory a level for each character, `AB` in `A/B`, so no
   directory holds more than 32 others: a remote filesystem lists a
   directory by asking a server, a page of names at a time, and the flat
   layout put over 1,000 in the top one. Its `SHARDING` file says which:
   flatfs's own line for the flat layout, `/holokeep/flatfs/shard/v1/next-to-last/2/nested`
   for the nested one. A directory made before keeps the flat layout, and
   Kubo reads only that one.
7. **Raw** (table `raw_blocks`): everything else, stored as bytes.

### Letting go of part of a file

A kept file's leaves are ranges of it, and [[Replication and Retention|trimming]]
lets go of leaves one at a time. When some of a file's leaves go and others
stay, the file becomes a **part**: the same file, with a hole punched where each
of those leaves was. A hole takes no space on disk, and nothing else in the file
is read or written, so letting go of one leaf takes a few milliseconds however
big the file is.

A part's bytes no longer match the whole file's multihash, so it can't keep that
name. It's moved to `shards/.parts`, sharded as the rest are, and named by the
same digest under a private multihash code (`0x307061`). Nothing that reads
flatfs looks there, and a part is never offered as a block. If the leaves that
went come back, the node puts the file back together as one whole file (see
[[#Moving files back to the shards]]) and the part is deleted.

The database's record of the change is on the disk before the hole is made, so
losing power in between can't leave it pointing at a hole.

Some filesystems can't punch holes or give a file a second name; exFAT can do
neither. There, the leaves that stay are copied out to be blocks of their own, and
the kept file is deleted. Every version before 0.10.0 did this everywhere: on one
machine, letting go of 1 MB of a 600 MB file took 5 seconds and wrote the other
599 MB again.

**Specialized stores must reproduce a block's exact bytes.** A store that
keeps a block as rows must be able to regenerate it byte for byte. So these
stores accept only [[Blocks and CIDs#Codecs|canonical]] blocks. A block
that's valid but not canonical falls through to the raw store. Every block
is verified against its CID when it's read out.

## Deltas

The delta store keeps each block either whole or as a **delta** on another
block that it keeps, called the **base**. A delta describes a block as
copies of pieces of the base's bytes, combined with some bytes of its own.
It uses git's delta format (see `src/delta.rs`), applied to the bytes of
whole blocks. Each row is compressed with zlib if that makes it smaller.

| Column | Meaning |
|---|---|
| `block` | The block, by interned multihash. |
| `base` | The block that this one is a delta on, or NULL if this one is stored whole. |
| `depth` | The most deltas that reading the block requires applying. |
| `zlib` | Whether `data` is compressed. |
| `data` | The block's bytes, or the delta, as stored. |

### Where deltas come from

The store never searches for a delta on its own. A delta arrives along with
a put: the store is told where a block's bytes came from (its
*provenance*), and one possible origin is a delta on a base.

- [[Git#Importing|Importing git]] gives each object that a git pack stored
  as a delta that same delta, converted into a delta between whole blocks.
- The [[Mount|mount]], when part of a file is written over, gives each new
  part a delta against the corresponding part of the previous version. The
  previous version's part is then turned into a delta on the new one.
- The mount also turns git objects that arrived whole into deltas on the
  next version of the file at the same path (see [[Git#Storage]]).

Deltas are computed by `delta::encode`, in the way git computes them: the
base is indexed by a rolling hash of its 16-byte windows, each match is
extended in both directions, and when a match is short, the encoder looks
past it for a longer one. On the pairs of objects that are stored as deltas
in the pack of the ripgrep project's repository, these deltas are 6%
smaller than git's after compression, and are found in a third of a second.

### When a delta is accepted

A delta is stored only if all of these are true:

- its base is in this store;
- the delta is shorter than the block;
- applying it produces the block;
- the chain of deltas stays at most 50 deep; and
- the chain doesn't loop back on itself.

Otherwise, the store keeps the block whole if it's a git object or a version
of a file that was written over. Any other block passes on to the next
store.

A block that's stored whole is converted to a delta when it's put again with
one. This doesn't happen if the whole form is smaller, or if blocks that are
already deltas on it would end up more than 50 deep.

When a base is about to be deleted, each block that's a delta on it is first
made whole, which also reduces the depth of the blocks built on those.

### Moving files back to the shards

Sometimes all of a file's leaves end up stored whole in the delta store,
with nothing stored as a delta on them. The node then moves the file into
the shards, where it's kept whole as one file, with its leaves recorded as
[[#Placement|ranges]] of it. The reason is that otherwise the database holds
as much data as the file itself, and a database that large is slow to
[[#Compacting|compact]]. Leaves end up this way when they're copies of a
file that the mount copied rather than moved, or that were written before
the mount started moving files (see [[Mount#Writing: overlays]]).

The node does the same for a file whose leaves are each a separate block
file in the shards. This is the case for data fetched from another mesh
member, which arrives leaf by leaf, and for files added before files were
kept whole. Such a file has one block file per leaf, and no whole multihash
(a hash of the entire contents) to name it by. Once it's kept whole,
Holokeep records that the whole file is the [[Claims#Same|same]] as its
root.

This work happens in the background, up to 4 GiB every ten minutes, biggest
files first. Each file is handled in its own transaction, and each leaf is
checked against its CID as it's written out. A file that compresses to less
than nine tenths of its size stays in the delta store. `hk repo compact`
does all of this work before compacting.

## Compacting

A SQLite database doesn't shrink its file when data is deleted. It keeps the
freed pages to reuse, as a memory allocator does. Usually that's right,
because the space is likely to be needed again. Giving the space back is
worthwhile after something that won't be repeated, such as importing a git
repository of loose objects, which first writes them whole and then rewrites
them as deltas. So space is only given back when you ask:

```
hk repo stat               # each database's bytes and free-bytes
hk repo compact --dry-run  # volume, bytes before, the most after, outcome
hk repo compact            # volume, bytes before, bytes after, outcome
```

- Compacting is safe to run while a mount and a daemon (the background node
  process) are running. It does nothing to a database that has no free
  pages.
- It uses SQLite's `VACUUM`, which rewrites the database through its
  write-ahead log (WAL, where SQLite records changes before applying them).
  Readers carry on meanwhile, but writers have to wait (see
  [[#Transactions]]).
- So that writers don't wait too long, a database with more than 256 MiB of
  pages in use is refused unless you pass `--long`, which asserts that
  nothing else is writing to it.
- A database whose filesystem has too little free space for the WAL is
  always refused.
- If any database is refused, the command exits with a non-zero status,
  after compacting the ones it can.
- A reader that's still inside a transaction can prevent the WAL from being
  emptied. The command's outcome says when this happens. The WAL is emptied
  by the next compact, or once nothing has the database open.

## Transactions

Every database is in WAL mode, so readers don't wait for a writer. There's
one catch: if a transaction has already read, and then wants to write while
another writer is active, SQLite fails it immediately, no matter how long
SQLite has been told to wait. Holokeep handles this with two functions:

- `Db::atomically` takes the write lock before the transaction starts, and
  waits for the lock if necessary.
- `Db::reading_first` is for work that usually only reads, such as catching
  up with a database volume (noticing what others wrote to it; see below). It starts
  without the write lock, so it isn't held up. If it turns out to need to
  write while another writer is active, it's rolled back and run again, this
  time waiting for the lock.

A transaction only needs to be large enough to keep the data in a valid
state. `hk add` and `hk git import` therefore pause regularly: every
second, they commit what they've done and leave the lock free for a tenth of
a second, which is long enough for anything waiting to try again. As a
result, if one of these commands fails or is interrupted, it leaves some
blocks behind. A retry skips over them. If there's no retry, they're
collected (garbage collected), since no keep holds them.

These commands can't pause in the middle of a file that's being kept whole
or imported in place, because a leaf is placed before its range within the
file is known. So a single large file holds the lock until it has been read
completely, about 2 s per gigabyte.

Something may hold the write lock for a long time: a large file as just
described, a [[#Compacting|compact]], or another writer's large
transaction. So each part of Holokeep waits only as long as suits it, and
whatever can't wait doesn't block anything else:

| What | Waits | Then |
|---|---|---|
| Opening a repo | Not at all, if nothing has changed | Opening only writes what has changed. Catching up waits a quarter of a second, then leaves it for next time, so reading is never held up. |
| Most commands | 10 s | Fail with `database is locked`. |
| [[Mount|hk mount]] | 2 minutes | The requested operation fails with `EIO` (an I/O error), since an application can't try again later. Reads continue meanwhile, and other changes wait (see [[Mount#Threads]]). |
| The mount's committer (which saves overlay writes into the soup) | 10 s | Tries again on its next tick. |
| [[Mesh|The daemon]] | 1 s | Tries again on its next tick, so it's never stuck long enough for other members to think it has gone. A fetch is asked for again every 10 s, and an audit (a check that members still hold blocks) finishes, leaving what it learned unrecorded. Data that members sent and the daemon couldn't accept, they send again. |
| Requests made to the daemon | 10 s | Whoever asked is told why it failed. |

## Backreferences

Every block's links are indexed by multihash, so "what links to this?" is a
simple query. The stores that keep links as rows (UnixFS, IPLD and claims)
answer from their own tables. For other blocks, the catalog reads the links
according to the codec when the block is put, and records them in the
`refs` table. A mount point's link to its anchor also goes into `refs`,
whichever store holds the mount point. The view `links (source, target)`
combines all of these. The command is `hk refs --back <cid>`.

## Catching up between catalogs

Two nodes may share a volume, such as a USB drive or a network database.
Writers tell other nodes what they wrote over the [[Mesh]]. So a catalog
that opens a shared volume only has to detect what it wasn't told.

A running node catches up on a
thread of its own (since 0.24.2), waiting nine times as long as each pass
took, and at least 2 s, so catching up never takes more than a tenth of
its time however slow the volumes are. Its other threads open the repo
without catching up. Before, the node had no catch-up of its own: it was
caught up with by whatever opened the repo next, which was the standing
jobs' thread, every 2 s. On miny each open looked at every shard of the
Drive volume, 8,800 looks through rclone taking 2.6 s, so that thread
never stopped and took a quarter of the processor.

While that thread runs it holds a lock on the repo's `catching-up` file,
and a command's catalog, or any other, opens without catching up (since
0.24.4): what another node wrote is seen a pass later, some seconds at
most. With no node running, a command catches up as it opens. The node
itself starts without catching up, leaving it to the thread, as on miny
the first pass after 10 hours once took 11 minutes of its start. Nor do
the gateway, the door or Amino catch up as they open at the start (since
0.24.5), before the thread holds its lock: the gateway's doing so held
miny's start five minutes.

A shard whose recording finds the database busy is left for the next
pass, and the pass goes on. Each shard is listed with no transaction
open and recorded after, so a pass given up on whole lost all it had
listed: on miny 43 passes of 78 gave up, and the next listed the same
shards again, each time longer, up to three minutes.

Each kind of volume is caught up with differently:

- **flatfs**: it compares each shard directory's modification time (mtime)
  with the time recorded when it last listed that directory, allowing a 2 s
  margin because of the coarse timestamps of the FAT filesystem. Some
  filesystems don't change a directory's mtime as files come and go, such as
  Google Drive's through rclone, so since 0.22.12 a writer also rewrites a
  stamp for each shard it changed, at most once a second each, and a shard
  counts as changed if either mtime has. Laid out flat, the stamps share
  one directory, `.stamps/<shard>`, so on a filesystem that asks a server to
  list, they're all had in one request; nested (since 0.24), each is beside
  its shard, `A/.B.stamp`, so the listing of `A` that finds its 32 shards
  has their stamps too, and writing one needs a listing of 64 names, not
  over 1,000. Since 0.23.8 each changed shard is listed with no
  transaction open, as each look on a remote volume is a round trip, then
  recorded, with the placements it brings, in a transaction of its own.
  What this node added or let go while it was being listed stands: only
  what's still cached as it was before the listing is changed. Since
  0.23.13 a shard only this node has changed since it was listed isn't
  listed again either. As it's listed, the node notes its stamp's mtime and
  its directory's (`shard_known`); as the node changes it, it reads the
  stamp's mtime first, and if that's as noted, notes the stamp's and the
  directory's mtimes as its change left them. A catch-up that finds the
  stamp as noted, and the directory's mtime as listed or as this node left
  it, takes the cache for what's in the shard. Another node's change
  rewrites the stamp, and a writer that doesn't stamp changes the
  directory's mtime, so either is listed. Google Drive keeps no directory's
  mtime: rclone shows one changed by this node's own writes for some
  seconds, then what Drive has, which is when the directory was made, so
  it's taken as listed. (0.23.12 went by both mtimes as the change left
  them, so on Drive it listed every shard anyway.) Before, a node that had
  written across a Drive volume listed every shard it wrote to as it
  started, for 24 minutes.
- **SQLite**: it uses a 64-bit **generation** number. Whenever a block
  arrives or leaves, database triggers stamp the block's row in the
  `generations` table with one more than the latest generation. A catalog
  remembers the latest generation it has seen for each volume and reads
  `WHERE generation > n`. Dissolved claims are stamped in
  `claim_generations`.

Only blocks are replicated between volumes, never database rows. Copying a
block means putting it, by multihash, into whatever forms the destination
supports.

A claim found on a flatfs volume is read as a claim, not only recorded as
bytes. On catching up or reindexing, each new block of at most 64 KiB is read,
and if it parses as a claim it goes into the catalog's claim index too. A
dissolved claim found there is read the same way but never recorded as a
placement, since it's its own CID. Since 0.22.14 it's filed in `.identity`,
named by the SHA-256 multihash of its bytes like any block, and read back as
what its bytes are: still the dissolved claim, by its identity CID, which its
signatures and tombs name. Its identity CID as a name would run to some 180
characters, more than rclone's encrypted names leave room for where a
filesystem allows 255 bytes. One filed by its identity CID, as before, is moved
to `.identity` when its shard is next listed. Listing a shard of `.identity`
again reads only files whose names aren't already known, since a name is the
digest of the bytes it holds: on a remote volume each read is a download, and
a node starting before 0.23.7 once read 936 of them, one at a time, for some
nine minutes before it answered anything. A claim sent to
the node that it held only as bytes on such a volume goes in the same way.
Without this, a member could hold a keep's signature as bytes on a shared
volume. It would take itself to have the signature and never ask for it, and
the keep would never count there. The 64 KiB limit spares reading every leaf
another node writes: claims are a few hundred bytes, and leaves are up to a
megabyte.

## Schema migration

Each store creates its tables if they're missing, and adds any columns it
needs after checking `pragma_table_info` (SQLite's list of a table's
columns). So opening an older repo upgrades it in place.

A change to data that's already in a repo is made once, in a single
transaction, and recorded by name in the table `migrations (name, at)`:

| Migration | Change |
|---|---|
| `mount points link to their anchors` | Record every UnixFS symlink to `/anchors/<anchor>` as a link (in `refs`) to the anchor. |
| `paths in the repo are recorded from it` | Rewrite the path of every work directory, and of every file committed from one, to start from the repo (see [[#Moving a repo]]). |

The set of tables and views in a database has a version number: `SCHEMA` in
the code. It's stored in the database's `user_version`, and it's raised with
every change to the tables or views. A build that finds a higher number than
its own refuses to open the database and says to use the newer build,
because reshaping the database the older way would break the newer build
that's still using it. `hk --version` shows the number that a build uses, as
in `holokeep 0.1.0 (schema 12)`. For each schema number, the directory
`tests/fixtures/repos` contains a repo made by the build that introduced it,
and every later build must still be able to open it.

## Volumes through rclone

A flatfs volume can be a folder of an rclone mount, which puts it on any
storage rclone reaches, such as Google Drive, and lets every machine that
mounts the same remote open it as a shared volume (since 0.22.13). What it
needs of the mount:

- `--vfs-cache-mode writes`, so files are written and renamed as on a disk.
- rclone has no hard links, so a block is renamed into place instead of linked
  (a block's bytes are what its name says, so renaming over one of the same
  name changes nothing), and kept files can't become parts.
- A folder's mtime may not change as files come and go (Drive's doesn't), so
  catching up goes by each shard's stamp too (see
  [[#Catching up between catalogs]]).
- Its own encryption, an rclone `crypt` remote, so the storage's owner can't
  read the blocks. Its password is only in each machine's `rclone.conf`, and the
  volume's superblock is inside that encryption, so restoring from the volume
  alone takes the rclone password as well as the user's passphrase: keep them
  together.

- **Add it on one machine first**, and on the others only once its `VOLUME`
  file shows through their own mount. rclone uploads a file some seconds after
  it's written, and puts that off each time the file's closed. A machine adding
  the folder before then finds no label, makes a volume of its own there, and
  whichever label reaches the remote last replaces the other. The first
  machine then no longer recognizes the volume and won't attach it, so nothing
  is written to the wrong one, but it has to be added again.

What a block costs there, as measured on Drive: about 0.6 s to make its
shard's folder, once per shard, which rclone does one at a time; then
some 0.2 s to look up its shard's listing, which rclone keeps only for
`--dir-cache-time`; the `fsync`s nothing. So a copy to a flatfs volume
writes 8 blocks at once (since 0.22.15), as most of the time is waiting,
and blocks in other shards needn't wait behind each other. Each is written
first beside where it goes, as `.put-…` in its shard, not in `.temp`
(since 0.22.16): rclone has a file made or renamed in a folder wait on the
others there, so writes all through `.temp` went one at a time. With every
shard made, 100 MB went into the mount in 13 s, against 26 to 40 s a
block at a time.

How long rclone keeps a listing matters more than any of that once a
volume's busy. Every lookup under the volume's folder needs that folder's
listing, some 1,000 shard folders, and every stamp written needs
`.stamps`' listing, as many again. With `--dir-cache-time 5s` they were
listed from Drive again every few seconds, and whatever looked meanwhile
waited: on miny, a `stat` of a shard folder took up to 5.3 s, uploads of a
few bytes up to 13 s, and a node starting up to 24 minutes. Given `1h`,
the same took 21 to 60 ms, 0.35 s at the median, and 18 s. rclone sees
its own machine's changes at once whatever the setting, but another
machine's only once the listing's due again, as Google's notice of
changes doesn't work for a remote in the app data folder; so a long one
suits a volume one machine writes. A block another machine wrote is then
found late, not lost.

Even an hour wasn't long enough on miny. A node's audits put second
copies of blocks on the Drive volume (see [[Replication as a Balance]]),
each into its own shard's folder and its claims' folders, picked as good
as at random among some 1,000; so most landed in a folder whose listing
had expired, and the first look into one took 0.5 to 0.6 s against 7 ms
for the next. Made on the node's loop, those copies held it for 1 to 25 s
at a time. Since 2027-01-02 miny's mount keeps listings for `1000h`, as
only miny writes to that volume: a second machine sharing it would want a
shorter one again, or to be restarted to see what the other wrote. And
since 0.24.9 those copies are made on a thread of their own, not on the
loop.

A mount can go away under a running node: on miny the kernel killed
rclone for want of memory (375 MB, of 956 on the machine). Before 0.24.1
the node went on writing blocks where the volume had been, making its
folder again on the machine's own disk, and rclone then wouldn't mount
over a folder that wasn't empty. Since, nothing makes a volume's own
folder but `hk volume add`: a write finding it gone fails, the node
warns once that the volume's missing and once that it's back, and a node
starting without it says where it was looked for. On miny the mount's
service gives rclone as long as it takes to start
(`TimeoutStartSec=infinity`), as a start replaying uploads left in its
cache took longer than systemd's 90 s and once longer than 10 minutes,
and `--buffer-size 0` keeps it from reading ahead into memory.

Go's `GOMEMLIMIT` must stay above what rclone needs: under it, Go
collects garbage all but without stop. At `250MiB` on miny, with rclone
needing 370 MB, it took 67% of the one processor at 2–4 MB/s moved; at
`700MiB` (since 2027-01-01, with 2 GB of memory) it takes 2–4% at the
same, and settles at 400–520 MB. It was the collector, not the crypt
remote's encryption, which is hundreds of MB/s a core.

A mount's service restarted while the node has folders open in it can't
unmount: rclone's stopped, the mount's left dead ("Transport endpoint is
not connected"), and the next rclone won't mount over it. `fusermount3
-uz ~/drive` lets it go. A volume whose label can't be read, as through
a dead mount, is left unattached as one that's gone is (since 0.24.6):
before, the repo wouldn't open at all, so miny's node stopped and
couldn't start again till the mount was let go. `scripts/rclone-volume.sh`
kills one of its mounts' rclone to check it.

`scripts/rclone-volume.sh [remote:path]` tries all of this with two repos
sharing a volume through two mounts: over a crypt remote of its own by default,
or a remote named.

## Moving a repo

A repo can be moved to another directory or disk. Stop its node and mount,
move or copy the whole directory, and start them with `--repo` naming the new
place (or leave a symlink at the old one).

The database records some files by path: each anchor's
[[Mount#Writing: overlays|work directory]], and each file read where it is
rather than copied in. Since 0.9.0, a path inside the repo is recorded
starting from the repo (`work/<anchor>/…`), so it's still right after a move.
Earlier builds recorded the whole path, so a moved repo's mount couldn't find
its work directories. The first time 0.9.0 opens a repo, it rewrites those
paths, even if the repo was moved before that.

Copying to another disk gives each file a new inode number, which is part of
how the node tells that a file hasn't changed. So after such a copy, the node
says that the files it was reading in work directories have changed, and the
mount commits them again.

Source: `src/store.rs`, `src/store/`.
