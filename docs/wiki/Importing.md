*Importing* turns files and directories on disk into blocks. `hk add`
produces **UnixFSv1** DAGs (graphs of linked blocks in the IPFS file
format). Their CIDs (content identifiers) are identical to those that
`ipfs add` produces in Kubo, the reference IPFS implementation, under its
**`unixfs-v1-2025`** profile (a named set of import settings). Whenever the
importer changes, the script `scripts/kubo-compare.sh` in the repository
checks this against a real Kubo.

## Parameters

These settings determine the resulting CIDs.

| Parameter   | Value                                                                             |
| ----------- | --------------------------------------------------------------------------------- |
| CID version | 1                                                                                 |
| Hash        | sha2-256                                                                          |
| Leaves      | raw (`0x55`)                                                                      |
| Chunker     | fixed size, 1 MiB (1048576 bytes), unless a chunker program is named (below)      |
| File layout | balanced, 1024 links per node                                                     |
| Directories | basic, switching to a HAMT once the directory would exceed 256 KiB (IPIP-499)     |
| HAMT        | fanout 256, murmur3-x64-64 of the name, most significant bits first (boxo `hamt`) |
| Metadata    | no mode, no mtime, but for what the mount commits (below)                         |
| Symlinks    | UnixFS symlink nodes, target as data                                              |

In this table, the *chunker* is what splits a file into pieces, and the
*leaves* are the blocks holding those pieces. A *HAMT* is a directory split
across many blocks, used for very large directories. *Mode* and *mtime* are
a file's permissions and modification time; a directory here has only an mtime.

**Modes and mtimes.** What the [[Mount|mount]] commits from a work directory
keeps each file's mode (its permission bits, 0644 included) and mtime
(seconds, and nanoseconds if there are any) on the file's root, written as
Kubo's `--preserve-mode` and `--preserve-mtime` write them. A file of one
chunk is then a dag-pb node over its one raw leaf, as a raw leaf has no room
for them. Kubo won't put them on a file with raw leaves at all, so the root's
CID isn't one `ipfs add` makes, though Kubo reads it. Changing only a mode or
mtime (`chmod`, `touch`) makes a new root over the same leaves. `hk get`
writes each file out with the mode and mtime its root has, if any: permission
bits only, never setuid, setgid or sticky.

What's imported with `hk add` or `hk watch` has its mtime said beside it
instead (since 0.13.2), so that its CID is still the one Kubo gives it. It's an
attribute, `hk.mtime`, in seconds since 1970: see [[Claims#Attributes]]. A file
or directory added again with another mtime has both, and is shown with the
earliest, as copying a file may only make its time later. A watched one's is
said once. An empty file or directory has none, since every empty one is the
same block. What was added before 0.13.2 can be given its mtimes by adding the
originals again.

Since 0.12.6 the mount also keeps each directory's mtime, written on the
directory's root the same way (on the root shard alone, if it's a HAMT), and
`hk get` writes it out once everything in the directory is there. An older
build reads these directories as any other, but drops the mtime of one it
commits a change to. When a directory's mtime moves is in [[Mount]].

**Files.** A file that fits in one chunk is just its single raw leaf. A
larger file is a tree of dag-pb nodes (dag-pb is the encoding UnixFS uses).
Each node has UnixFS `Data` with the type File, the `filesize`, and the
`blocksizes` of each child. It links to its children with PBLinks (dag-pb's
link structure) that have empty names, and whose `Tsize` is the child's
cumulative size. The dag-pb fields are written in the order Kubo uses:
Links before Data.

**Directories.** Directory entries are sorted by the bytes of their names. A
link's `Tsize` is the child's block size plus the sum of the Tsizes of the
child's own links.

## Chunkers: cutting where a program says

`hk add -s <chunker>` cuts files into leaves where a program says, and by size between
(since 0.18.3). A *chunker* is a WASM program, as a view is (see [[Views#Programs: views in WASM]]),
kept in the soup's `chunkers/` folder and named by its file's name, or given by its CID.
Kubo's fixed 1 MiB stays the default, and what's cut otherwise has other CIDs than `ipfs add`
gives, though Kubo reads them all the same: they're ordinary UnixFS, raw leaves of other sizes.

```sh
cp chunkers/*.wasm ~/soup/chunkers/    # from holokeep's repo: tar, zip and fastcdc
hk add -s tar backup.tar
hk add -s fastcdc disk.img
```

holokeep's repo has three:

| Chunker | Cuts | So that |
|---|---|---|
| `tar` | where each file's bytes in a tar begin and end | they're the same leaves as the file imported alone: a tar and the files it holds are mostly the same blocks |
| `zip` | where each file's bytes in a zip begin and end, packed or not | a file stored unpacked has the leaves it has alone, and one packed is shared by zips that pack it the same way, as two versions of a `.docx`, `.epub` or `.jar` mostly do |
| `fastcdc` | by what's in a file (FastCDC, 2020), some 256 KiB apart, from 64 KiB to 1 MiB | a change moves only the cuts near it: a disk image or database changed in the middle keeps its other leaves. Cut by size, every leaf after the change is another |

- **Small files in an archive aren't cut around**: those under 16 KiB stay in the leaves
  around them, as a block of their own would cost more than sharing it saves.
- **Packed bytes never match a file unpacked.** A `.tar.gz` is one stream packed, so
  nothing in it lines up with anything; `tar` cuts a plain tar only.
- **Between cuts the file's cut every 1 MiB, from each cut**, so a file in a tar has the
  same leaves at any place in it, and no leaf is longer than any other import's.
- **A chunker can't make a file wrong.** It only says where to cut, and hk takes the bytes
  itself, so one that's wrong makes leaves that are shared less. Its cuts must each be
  after the one before and before the file's end, or the import fails.
- **A file it doesn't read is cut by size**, as `tar` does with what isn't a tar, with the
  CID `ipfs add` gives.
- **What a chunker cut says so**: the attribute `hk.chunker` on its root names the
  program by CID (see [[Claims#Attributes]]).
- It runs under the same limits as a view, interpreted at first and compiled in the
  background. `fastcdc` reads every byte, so 256 MB took 0.8 s where cutting by size took
  0.5 s; `tar` and `zip` read only their headers.
- `.souprules` names one for what's saved through the mount and what's watched, as
  `*.tar chunker=tar` (since 0.18.4; see [[Rules]]). `hk add -s` takes one in a repo of your
  own, but not from a thin client or in another user's repo, so far.

**Writing one.** It's built as a view is, with `gives = "cuts"` in its `hk-view` section.
`open()` says 1 if it cuts the file, or 0 to have it cut by size; then each `next()` is the
next place to cut, or -1 when there are no more. `chunkers/hk.rs` in holokeep's repo does
that much for a program written in Rust, which says only `cuts(size)`, where to cut, in
order. A chunker is no view, and a view no chunker: naming one as the other is refused.

## Extractors: what a file says of itself

An *extractor* is a WASM program, as a chunker is, that reads a file as it's imported
and says something of it: when and where a photo was taken, who sang a song (since
0.18.6). What it says becomes the file's attributes, named `hk.` and the extractor's
table: `hk.exif.taken`, `hk.audio.artist` (see [[Claims#Attributes]]). They're worked out,
not said by anyone, so any machine reading the same file says the same, and they're there
under every name the file has, as extended attributes in the mount:
`getfattr -d -m user.hk.exif ~/soup/Photos/a.jpg`.

```
cp extractors/*.wasm ~/soup/extractors/   # from holokeep's repo: exif and audio
```

| Extractor | Reads | Says |
|-----------|-------|------|
| `exif` | JPEG, TIFF, HEIF, PNG and WebP with EXIF in them | `taken` (`2019-06-01 14:03:07+02:00`), `make`, `model`, `lens`, `software`, `width`, `height`, `orientation`, `latitude` and `longitude` (degrees, south and west below 0), `altitude`, `exposure` (`1/250`), `aperture`, `iso`, `focal` |
| `audio` | MP3's ID3, FLAC's and Ogg's Vorbis comments, M4A's tags, and the rest the `lofty` crate reads | `title`, `artist`, `album`, `albumartist`, `genre`, `date`, `track`, `disc`, `seconds` |

- **Rules run them as files come in**: `*.jpg extract=exif` in a `.souprules`, for what's
  saved through the mount and what's watched (see [[Rules#`extract=`]]).
- **`hk extract <name> <path...>` runs one over what's in the soup already**, a path of
  the soup or a CID each, so `find` picks which:
  `find ~/soup/Photos -iname '*.jpg' -exec hk extract exif {} +`. It prints what it said,
  a line each.
- **A file it doesn't read it says nothing of**, and one that fails is said on stderr:
  the file's imported nonetheless.
- It runs under a view's limits, and gives at most 64 KiB of TOML a file.

**Writing one.** It says `gives = "attrs"` in its `hk-view` section. `open()` says 1 if it
may read the file, or 0; then `attrs()` gives what it says, as TOML, where and how long in
its memory as a view's pieces are. Each name is under a table (`[exif]`, then `taken =
...`), so none can be one of hk's own; text and whole numbers are kept as they are, and
fractions, times and true or false as text. A list is refused. `extractors/hk.rs` in
holokeep's repo does that much for a program written in Rust, which says only
`said(file)`, given the file to read and seek in.

## Hidden files

By default, `hk add` skips names starting with `.`, as Kubo does when run
without `--hidden`. Overlay mounts (writes made through `hk mount`; see
[[Mount]]) do include hidden files when they import.

## Extension and type tags

Each file that comes into the soup under a name is tagged with the name's extension, lowercased: `IMG_0042.JPG`
gets `ext:.jpg`. When that extension wraps another, as a compressor's (`gz`, `bz2`,
`xz`, `zst`, `lz4`, `lz`, `lzma`, `z`) or a leftover's (`bak`, `orig`, `old`) does, the
two together are a tag too: `backup.tar.gz` gets both `ext:.gz` and `ext:.tar.gz`, and
`syslog.1.gz` gets `ext:.1.gz`. A CID carries no name, so this
keeps a hint of what the bytes are, for queries like `tags/ext:.iso,-@played/` (see
[[Mount#Tags and queries]]). A name with no extension, one whose only `.` is at its
start (`.bashrc`), or one with anything but letters and digits after its last `.` gets
no tag. A version's numbers aren't an extension, so they're passed over for the one
before them: `libogg.so.0.8.5` and `libfoo.so.1` get `ext:.so`, `archive.7z.001` gets
`ext:.7z`, and a name of nothing but numbers (`backup.2024.12.01`) gets none. A wrapper
still counts as one: `syslog.1.gz` gets `ext:.gz` and `ext:.1.gz` (since 0.8.31; before,
`libfoo.so.1` got `ext:.1`). Each file gets a claim of its own, as `hk tag add` makes, so `hk tag rm`
removes one without touching the rest.

It's tagged with its type too, as `file` sniffs it of its first 64 KiB: `mime:image/png` with `mime:image/*`, and
`mime:text/plain` with `mime:text/*` too for anything `file` reads as text, such as
JSON or SVG. A MIME type is a best guess for finding things by, not the one thing a
file is. What `file` doesn't recognize (`application/octet-stream`) and empty files get
none. Under `tags/` these show as `mime:image%2Fpng` (see [[Mount#Tags and queries]]).

This is done for (since 0.13.3; before, only `hk add` gave `ext:` tags, and nothing `mime:`):

- what `hk add` and `hk watch add` add;
- what's new, renamed or changed in a watched folder or through the mount, as files
  unpacked by `unzip` are, once it's committed. A renamed file gets its new name's tags
  and keeps its old one's, as it was known by that too. What's saved over a file is
  sniffed afresh, so the new contents have the type they are now.

Only tags that are missing are given, and only to what's new under its name, so a tag
taken off with `hk tag rm` stays off till the file is renamed or changed. A machine
with no `file` command gives `ext:` tags alone.

`ext:` tags are given at once. Finding a file's type means reading it, so each new file
is only noted as unread, in the same transaction that adds it, and the node reads it in
the background soon after (since 0.14.0). If the node is stopped it carries on when it
next runs. Where no node is running, `hk add` and `hk watch add` read what they added
before they finish. A thin client, or another account on the machine, reads its own
files as it adds them.

## Words

As the node reads a text file (one with the tag `mime:text/*`), it indexes the words in
its first 64 KiB, so `hk find` can find it by them (see [[Claims]]). It also checks,
when it starts and every ten minutes, for text files it holds but hasn't indexed, such
as those another machine added, and forgets the words of files that are gone or no
longer tagged as text. A file that was only trimmed from this machine keeps its words.

The index is `words.db` in the repo. It's about a third the size of the text it covers,
and can be deleted: the node makes it again.

`scripts/tag-backfill.py` gives the same tags to what was in the soup before that: it
walks the mounted soup and looks at each committed file. It only reports what it would do unless given `--apply`; `--no-mime` tags by name alone
and reads nothing. `--fix-versions` also takes off the `ext:.1`-style tags the older
rule gave a version's last number. Sniffing fetches whatever this machine doesn't hold, a second or more
a file, so it reads `--jobs` files at once (16 by default). With `--apply` the `ext:`
tags are given as soon as the walk is done, and `mime:` tags batch by batch, so a run
that's stopped keeps what it did and the next one skips it.

## In place: `--nocopy`

`hk add --nocopy` doesn't copy the contents of files, much like Kubo's
filestore. Instead, each leaf is recorded as a range (blob, offset, length)
of the original file where it is. A range is only served while the file's
fingerprint (its size, modification time and inode number) is unchanged.
After that, reads fail, reporting the data as stale, rather than returning
the wrong bytes.

With `--nocopy`, nothing watches the file, and no anchor (a name whose value
can change) is created. To follow a file or directory as it changes, watch
it, as described next.

## Watched: `hk watch`

`hk watch add <path>` does the following:

1. imports a file or directory in place, as `--nocopy` does;
2. mounts it on an anchor, so that the anchor tracks it (see
   [[Anchors and Names]]);
3. keeps the anchor (marks it not to be deleted); and
4. prints the anchor.

While the node is running, it watches every directory inside the path (using
inotify, Linux's file change notifications). When something changes, it
imports the path again and moves the anchor to the new result. A changed file
is detected by its fingerprint and read again. A file that hasn't changed
since the last import isn't read at all; it's assumed to be the same as
before. The path is also imported once more when it's first watched, and each
time the node starts, to catch changes made while nothing was watching.

Only this machine knows where the watched path is. The location is never
stored in the soup.

Anything that the [[Rules]] say to `skip` isn't imported. The built-in rules
skip downloads that are still in progress (`*.part`, `*.crdownload`,
`*.download`, `*.partial`, `*.tmp`). So a download is imported once, when
it's renamed to its final name. The root's `.souprules` file, and any
`.souprules` files in the watched directory or below it, can add more rules.
Where rules disagree, the one in the nearer file wins.

```
hk watch add <path>             # watch it, printing its anchor
hk watch ls                     # path, anchor, root, files, size, how many stale
hk watch ls --files [<path>]    # each file read in place: ok, changed or gone
hk watch rm <path|anchor>       # stop watching, whatever state it's in
```

Stopping a watch leaves the anchor at what was last imported, and it stays
kept. As with `--nocopy`, data that's read from the original files remains
readable for as long as those files are unchanged. Copies held by other mesh
members stay where they are.

## Copying

A plain `hk add` copies the data. A file that has more than one leaf and is
over 64 KiB is written, as it's read, as one whole file into the shards
directory (the repo's directory of block files; see [[Storage]]). Its leaves
are then recorded as ranges of that copy, so they stay contiguous on disk.
Smaller files are stored block by block.

Source: `src/import.rs`, `src/view/wasm/cuts.rs`, `src/view/wasm/attrs.rs`, `chunkers/`, `extractors/`, `src/dag.rs`, `src/hamt.rs`, `src/chunker.rs`, `scripts/kubo-compare.sh`.
