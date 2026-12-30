`hk mount <dir>` shows the soup as an ordinary filesystem, so that any program can
read and write it. It uses FUSE (Linux's mechanism for filesystems implemented by
ordinary programs), written in pure Rust, with the `fusermount3` helper, and runs
until interrupted. With `--read-only`, anchors can't be written either.

The mounted filesystem contains:

```
<name>/…            what the account's root anchor names
cid/<cid>/…         whatever is at a CID; looked up by name, never listed
anchors/<anchor>/…  what each anchor is now, writable
tags/<tag>/<name>/… what's tagged so, or matches a query of tags
machines/<name>/…   each machine's machine anchor, as its shell
```

(An *anchor* is a permanent identity whose value changes; a *CID* is the name of a
block by its hash. See [[Data Soup]].)

A short name (the last 12 characters of a CID, as listings show it: see
[[Blocks and CIDs#Short names]]) works under `cid/` and `anchors/` as a symlink to the
whole CID beside it, so `readlink ~/soup/cid/q7xk2m4abcde` says the CID in full, and
`cd ~/soup/cid/q7xk2m4abcde` goes there. A short name that matches nothing, or more
than one CID, isn't there. Finding one reads every hash the repo knows, about half a
second on a million; the kernel then keeps it for a second. (Since 0.12.10.)

Commands that take a path of the soup take one beginning with a CID as one under
`cid/`, as `ipfs` does: `hk cat <cid>/notes/a.md`, or `hk cat /ipfs/<cid>/notes/a.md`,
is `hk cat cid/<cid>/notes/a.md`, and so is a view after the CID, `<cid>@zip/a.txt`.
(Since 0.18.13.)

UnixFS (the IPFS file format) directories appear as directories, files as files, and
symlinks as symlinks, except for mount points (below). A block with any other codec
reads as its raw bytes. Another account's blocks are treated as nonexistent. Anchors
and tags are looked up again every second, so the mount keeps up with changes to
them.

## The top

The top directory of the mount shows the account's root anchor (see
[[Anchors and Names]]), alongside the directories `cid`, `anchors`, `tags` and
`machines`. Those four hide any entries of the root with the same names.

`machines/` lists each machine of the user's that keeps a machine anchor (see
[[Servers#Machine anchors]]), by its device name, or by its peer ID where two share a
name or the name won't do as a file's. Each is that anchor's directory, as
`anchors/<anchor>` is. It's a view, like Linux's `/proc`: nothing in the soup names it,
and the paths through it aren't part of any protocol, only of the mount and of
`hk fs` and `hk shell`, which take the same paths. You write to the top
directory as to any anchor, with one difference: **`mkdir` at the top creates a new
anchor** (an empty directory) and names it with a mount point. The same happens for a
`mkdir` anywhere that the [[Rules]] say to *detach* what's created (give it an anchor
of its own).

## Tags and queries

`tags/` lists each tag that something has, by name (or by CID, for one that has no
name). Each tag is a directory of what has it.

- **Tag names.** A tag's name can hold what a file's name can't, so under `tags/` a
  `/` is written `%2F`, a `%` is `%25`, and a NUL is `%00`, as a URL writes them:
  `mime:text/plain` is the directory `mime:text%2Fplain`. Looking one up reads any `%`
  and two hex digits this way, in either case. No substitute character is used, since
  a tag that happened to have that character in its name would then clash with it.
  Tags keep their own names everywhere else (`hk tag find mime:text/plain`).

- **Names.** Each block in it has the name that directories most often give it: a
  photo linked as `IMG_0042.jpg` is listed as that. When two blocks would get the same
  name, the one this machine knew of first keeps it, so a newcomer never renames what's
  already listed. The others have `~` and the start of their hash put before the
  extension (`photo~lt75br5u.jpg`). A block no directory here names, such as an
  anchor's value, is listed by its CID.
- **Looking up.** Besides its listed name, a block in it is found by its CID, by any
  name some directory gives it, and by `~` and its mark at the end of any stem:
  `photo~lt75br5u.jpg` finds it whether it's listed so or not, so that's a path that
  never changes, for scripts and saved links.
- **Queries.** A name under `tags/` with `,` or `+` in it, or `-` at its start, is a
  query, looked up and never listed. `,` means *and*, `+` means *or*, and `-` before a
  tag means *not*. `,` binds tighter, so the query is a sum of products:
  `game,ext:.iso+emulator,-old` is what has both `game` and `ext:.iso`, together with
  what has `emulator` but not `old`. Each term must start with a tag that isn't
  negated. A query matching nothing is an empty directory, not an error.
- A whole name that is a tag is that tag, even if it contains `,` or `+`. Within a
  query, such a tag can't be named.
- **Collections** are the folders of whatever is tagged `collections`. Ordinarily that's
  one anchor, mounted at `collections/` in the root, set up once:
  `mkdir ~/soup/collections`, `hk fs anchor ~/soup/collections`, then
  `hk tag add --anchor collections ~/soup/collections`. Where it's mounted doesn't matter,
  nor does whether it's mounted at all. A new collection is then just
  `mkdir ~/soup/collections/<name>`, filled by `cp` or `ln`, which name the files'
  blocks again rather than copying them (see Writing). In a query, `@name` is what's directly in every such folder named `name`, and a mount
  point there counts as what its anchor is now: `tags/@gamecube,-played/`. A friend's
  collections, shared and tagged, add to yours. Under `tags/@gamecube/`, files have the
  names the collection gives them. `hk fs stat` says which collections hold a file, as
  `in @gamecube @favourites`.
- **Saved searches** are symlinks: `ln -s ~/soup/tags/game,ngc ~/soup/Games/GameCube`
  puts that query in the soup, where it's kept, versioned and synced like any link.
- `hk fs` takes the same paths: `hk fs stat ~/soup/tags/game,ngc/zelda.iso`.
- **Without a tag** (since 0.22.21): `name@-tag/` is a folder that's an
  anchor (as each made at the soup's top is) without what's tagged `tag`:
  `~/soup/personal@-attic/` is `personal` without anything tagged `attic`, at any depth
  and through mount points under it, so a program pointed there, as Obsidian at a
  vault, sees only the rest. Several are left out with commas: `personal@-attic,-big`.
  Tagging a folder leaves out all that's in it, so one tag hides a whole tree; a mount
  point is left out if its anchor's tagged (`hk tag add --anchor`) or what it is now.
  What's shown is the anchor itself, written to as it is: only looking up and listing
  leave things out. It's only looked up where nothing has that name, never listed,
  like `name@@`, and it's the mount's alone: `hk fs` doesn't know it. A mount point
  whose own name has `@-` in it is taken as one, so don't name one so.
- **Removing untags.** `rm` of a file under a tag (since 0.22.10) takes that tag off
  it, and nothing else: the file stays wherever it is, with its other tags. So
  `rm ~/soup/tags/unreviewed/*` marks everything a job tagged as reviewed. Under a query
  it's refused, as a query is no one tag, and a read-only mount refuses it too.

## Mount points

A symlink to an anchor (`/anchors/<anchor>`) is shown as the anchor itself (see
[[Anchors and Names#Mount points]]). This symlink is called a **mount point**. So the
names in the root appear as directories, and tools that won't follow symlinks, such
as Obsidian, can see the anchors' contents.

- `ln -s ~/soup/anchors/<anchor> name` creates a mount point anywhere writable.
- An anchor that has no value yet, as created by `hk anchor new`, appears as an empty
  directory you can fill, both at `anchors/<anchor>` and at any mount point for it.
- An anchor whose value isn't present on this machine is shown as the symlink.

Behaviour at a mount point:

- **Writes** below a mount point go to its anchor. The directory that contains the
  mount point doesn't change.
- **Another user's view** of an anchor (see [[Anchors and Names#Views]]), reached at
  `anchors/<view>` or through a mount point to it, shows what counts in their view, if
  they've allowed this user to read it. Writing to it fails with `EROFS` (read-only
  filesystem) unless they've also allowed this user to write it, in which case what's
  written is set for their view. A mount point inside the view refers to *their* view
  of the anchor it names.
- **Renaming** a mount point renames the link, into another anchor too, and the
  anchor it names is untouched, so `mv` keeps it an anchor. A mount point is shown as
  the directory it mounts and is never empty, so a rename over one fails with
  `ENOTEMPTY` rather than dropping its link. For moving anything else between
  anchors, see [[#Writing: overlays]].
- **`rmdir`** on a mount point removes the link, whatever the anchor contains, like
  unmounting; the anchor is left as it was. `rm -r` removes the anchor's contents
  first, as it would for any directory.
- **Loops**: a mount point whose anchor is already above it in the path is shown as a
  symlink.
- The operating system requires `mkdir` to answer with a directory and `symlink` with
  a symlink, so each answers with what was asked for. The kernel sees what's really
  there on its next lookup, within a second.
- **Changed from outside**: the mount doesn't tell the kernel of changes made outside
  it, so for up to a second the kernel keeps the inode it last looked up. If a path,
  or a directory above it, has become a mount point meanwhile (as `hk fs anchor`
  makes one), writing, opening or hard linking through that inode goes on into the
  anchor mounted there, as the path is now.

## Inodes

The kernel allows a directory only one parent. (An *inode* is the kernel's record of a
file or directory.) So a directory that can be reached by two paths has two inodes: for
example an anchor at `anchors/<anchor>` and at each of its mount points, or one
directory block at two paths under `cid/`. A file's block, in contrast, is a single
inode wherever it's reached, like a hard link.

## Reading

- Listing a directory doesn't fetch any files: sizes come from the `Tsize` values in
  the directory's links. Like the size reported by `stat`, they're only advisory.
- A read fetches only the chunks that cover the requested range.
- Data that isn't here is requested from the running node, which fetches just those
  blocks from mesh members, asking for everything that a single read or listing needs
  at once.
- The same applies to data needed to commit an overlay (explained below) or to merge a
  fork (diverging versions of an anchor). If something is found to be missing during a
  commit's database transaction, it's fetched after the transaction ends, because the
  node would otherwise wait on that transaction to write the data. The commit is then
  retried immediately. This proceeds one level of the tree at a time.

## Versions: `name@@`

A name with `@@` after it is a read-only directory of what that name has been, as in
ClearCase's version-extended names: `Mount.md@@/` holds each version of `Mount.md`.

- Entries are numbered from the oldest, `1`, `2`, …, with 0s before the smaller numbers
  so that all are the same length and sort as text (`01` … `12`). A number is found with
  or without its 0s, so `name@@/1` still works once there are ten. The entries are the
  versions `hk fs log` lists that had something there.
- `ls -l name@@/` shows when each was made, in local time: a file's version keeps its
  own mtime if it has one, and otherwise, like a directory's version that says none, is shown with the
  time its set was made. Every version's ctime is the time its set was made, so
  `ls -lc name@@/` lists when each was saved. (Before 0.8.23 a file version with no
  mtime of its own showed the time the mount started.)
- `name@@/-1` is the version before the current one, `-2` the one before that, and so
  on. Once the name has been removed, `-1` is the last version it had, so a removed file
  can be found again as `name@@/-1`.
- A file's version is its block, and a directory's version is the whole tree as it was.
  A mount point's versions are its anchor's values, as is `anchors/<anchor>@@/`.
- `.@@` is the versions of the directory it's in: inside a mount point, its anchor's
  values, and at the top, the root anchor's, which has no name of its own to put `@@`
  after. (Since 0.8.23.) There's no `..@@`, since `../.@@` already says it.
  Mount points within an old tree show their anchors as they are now, just as they do
  under `cid/`: what a whole soup looked like at some time is a question for an
  explicit view, not for `@@`.
- `name@@` is never listed, so tab completion and `ls` don't show it: type it. It's only
  looked up when no file of that name exists, so a real file named `x@@` is that file.
- Versions are copied out with `cp` like any other file; copying a whole one inside the
  soup names its block again (see Writing).

## Where it is: `name@^`

A name with `@^` after it is a read-only directory of symlinks, one for each folder in
the soup that holds what that name is (its block): the folder it's in, folders where
it's copied under any name, and older versions of folders that had it. These are the
block's backlinks, followed up to places you can go to. (Since 0.12.11; 0.12.10 had
`name@=`, which linked to each copy rather than each folder.)

```
$ ls -l IMG_0412.jpg@^/
Unsorted           -> ../../Unsorted
2019               -> ../../Pictures/2019
Downloads~k2a7qz3m -> ../../Downloads@@/3
q7xk2m4abcde       -> ../../cid/bafy…q7xk2m4abcde
```

- Each entry is named as the folder is. A folder with no name of its own goes by the
  short name of its anchor or CID: the top of the soup, the top of an anchor that's
  mounted nowhere, or a kept folder under `cid/`. Where two folders have the same
  name, the first keeps it, and the others have `~` and a mark of where the link
  points after it.
- The order: folders that have it now, then older versions, then kept loose folders;
  among those, mounted paths before paths under `anchors/`.
- A folder that has it now is linked to as it is, so `cd` works. Where only an older
  version had it, the link is to that version of the folder under `@@/`:
  `dir@@/<n>` if the folder's own parent is still there, else through the nearest
  folder above that is, `above@@/<n>/dir`. `file name@^/*` shows which are which. A
  folder where no version still there had it isn't listed.
- A folder is listed once, however many ways lead to it. An anchor mounted in two
  places is one folder, listed at the better path: one that's there now, then one
  that's mounted rather than under `anchors/`.
- An entry doesn't say what the copy is called in that folder. The mount gives a
  file the same inode wherever it is, so
  `find -L name@^/ -maxdepth 2 -samefile name` finds it.
- What's in an anchor that's mounted nowhere is under `anchors/<anchor>/…`, and
  what's in a kept folder that no anchor has and nothing links to (what `hk add`
  makes, till it's put somewhere) is under `cid/<cid>/…`: it needn't be in the root
  to be found. A folder like that which nothing keeps is left out: it's usually old
  history whose sets are gone, waiting to be collected, and one folder can have
  hundreds of those.
- The links are relative, so they work wherever the soup is mounted.
- `.@^` is the folder it's in, as with `.@@`. It works anywhere a name is looked up,
  `tags/`, `cid/` and `@@/` included: `tags/beach/PXL_xyz.jpg@^/`, `a@@/2@^/`.
- Like `name@@`, it's never listed, and only looked up where no file has that name.
  Finding the folders climbs every version of what links to the block, so it can take
  a moment; what's found is kept for 10 seconds, enough for `ls -l` to ask after each.
- `hk lost ls` names blocks the same way, and lists one under `cid/` (marked "in no
  anchor") only where it has no other name. An anchor's value now counts as current
  where the anchor is mounted; before 0.12.10 it was always called replaced.

## What's inside a file: `name@zip`

A file's name with `@` and a view's name after it is the file opened up by that
[[Views|view]], read-only. `zip`, `tar` and `gzip` are built in (the last two since
0.15.7), and any others are [[Views#Programs: views in WASM|programs]] in the soup's
`views/` (since 0.16.0):

```
$ ls photos.zip@zip/
2019  index.html
$ cp photos.zip@zip/2019/IMG_0412.jpg .
$ grep -r TODO backup.zip@zip/src
$ ls outer.zip@zip/inner.zip@zip/       # a zip in a zip
$ ls src.tar.gz@tar/                    # a tar, gzipped or not
$ less server.log.gz@gzip               # one file, so not a directory
```

- **A view asked for by name is always tried**, whatever the file is called or looks
  like, as a file may have several good readings: a `.docx` is a zip and also a
  document. If the file isn't one the view can read, there's nothing there.
- **`name@/` suggests views.** It's a directory of symlinks, one for each view that
  looks likely to open the file, such as `report.docx@/zip`, which links to
  `../report.docx@zip`. They're chosen by how the file begins, so a view that isn't
  suggested may still work. If none is likely, it's empty.
- Like `name@@`, neither is listed, and a real file with that name wins. An `@` with
  no view's name after it means nothing, so `first.last@gmail.com` and `icon@2x.png`
  are only ever files.
- A file must be a block first, so one just saved can be opened this way once it's
  committed, about a second after it's last written to.
- It works anywhere a file is: `cid/<cid>@zip/`, `notes.zip@@/1@zip/`, `tags/…`.
- Nothing in a view is written to the soup. Copy a file out to keep it there.

What each view shows is in [[Views#Zips]], [[Views#Tars]] and [[Views#Gzip]].

### Linking a view: `hk view`

`hk view zip photos.zip photos` (since 0.15.6) makes `photos/` the same directory as
`photos.zip@zip/`, under a name of its own, which is listed like any other.

- **It's of the file's contents, not its name.** It keeps them, so `photos.zip` can be
  changed, moved or deleted, and `photos/` stays as it was. On other machines in the
  mesh, the contents are copied along with the folder that has the link.
- **If the file is an anchor, the view follows it**: `photos/` is whatever the anchor is
  now. If that stops being a zip, opening `photos/` fails with "Not a directory".
- `rmdir photos` or `hk fs rm photos` removes the link, whatever is in it. `rm -r` fails,
  as it tries to delete each file inside first, and those are read-only.
- The file and the new name are both paths in the soup. The file can't be inside another
  view yet (`outer.zip@zip/inner.zip`).

`tar` and `gzip` can be linked the same way: `hk view gzip server.log.gz server.log` is a
file, removed with `rm`. A view that's a program is linked by its CID, as
`/cid/<cid>@<program's CID>`, and is kept and copied with the link.

It's stored as a UnixFS symlink with one of two targets, which the mount shows as the
view, as it shows a [[Anchors and Names#Mount points|mount point]] as its anchor:

| Target | What it shows |
|---|---|
| `/cid/<cid>@zip` | those contents, always |
| `/anchors/<anchor>@zip` | whatever the anchor is now |
| `/cid/<cid>@<program's CID>@tar` | those contents, gone through a program and then `tar`, as `hk view tar src.tar.xz src` makes (since 0.18.0) |

- The name of one built in is looked up by each machine's own `hk`. One that doesn't have that
  view shows a plain symlink, and still keeps and copies what it's of.
- A link through more than one view is only a plain symlink to an `hk` before 0.18.0, which
  doesn't keep or copy what it's of. So update every machine before deleting the file it was made
  from.
- `hk cat`, `hk get` and `hk fs ls` follow it too, if it's in the path they're given.
- Anywhere else it's an ordinary symlink: `hk get` of the folder it's in writes it out as one, which
  leads nowhere, and Kubo doesn't know to fetch what it's of. A folder published as a
  [[Capabilities|capability]] has the symlink, without the file.
- An ordinary symlink works too, and follows the file's name instead:
  `ln -s photos.zip@zip photos`.

## Extended attributes and tags

Each path has extended attributes, which `getfattr -d <path>` lists (since 0.8.25):

- `user.hk.cid` is the CID of the block at the path. A file only in the work directory,
  not yet committed, has none.
- `user.hk.anchor` is the anchor whose top the directory is: a mount point's anchor, or
  the root anchor at the top of the soup.
- `user.xdg.tags` is the path's tags, by name, separated by commas, in the format Dolphin
  and Baloo use for their own tags. At an anchor's top these are the anchor's tags,
  since the anchor stays the same through every edit and a tag on the folder's current
  contents would be left behind by the next one. Anywhere else they're the tags of the
  block at the path.

Setting `user.xdg.tags` (`setfattr -n user.xdg.tags -v "music,old" <path>`, or Dolphin's
tag panel) tags and untags until the tags are exactly those given; removing it untags
everything. That needs a writable mount. The `user.hk.*` attributes can only be read.

Any other `user.` attribute can be set to anything (since 0.13.0), and is kept as a
claim about the file's contents: see [[Claims#Attributes]]. So
`setfattr -n user.xdg.comment -v "from a webtoon" <path>` is the same as `hk note`. A
file that's just been written can't be given one until it's committed, some seconds
later.
On the command line, `hk tag add music,live <path>…` tags each path with both, and
`hk tag rm` takes a list the same way, so a name given there can't have a comma in it.

A tag that has no name, made with `hk tag add --cid`, is shown by its CID.

A file in an overlay's work directory, as everything written through the mount is,
has a `user.hk.cid` once it's committed, and keeps it until it's opened to write
again. A directory there has one once nothing of its anchor is waiting to be committed
(before 0.8.27, neither had one).

## Writing: overlays

Writing to an anchor turns it into an **overlay mount**: changes are collected in a
work directory laid over the anchor's saved value, and later *committed* (saved into
the soup).

- **Opening a file for writing** creates it in the anchor's **work directory**
  (`work/<anchor>/` in the repo, wherever the repo is: see
  [[Storage#Moving a repo]]). It has its full size from the start but is sparse
  (takes no disk space where nothing is written). Its contents are **copied as they're
  used**: first the 1 MiB chunks that a read or write touches, and the rest in the
  background. A chunk is marked as copied before anything is written into it, so an
  interrupted mount resumes cleanly. As a result, even a large file that exists only on
  another node can be written to immediately.
- **New files** go into the work directory, with the mode they're made with.
- **Modes and mtimes.** A file's mode and mtime are shown as it has them: in the work
  directory, or as its root says them (see [[Importing#Modes and mtimes]]). A file
  that says none shows 0644, and the mtime said when it was imported. If no one said
  one, it shows the start of 1970, for unknown. (Before 0.13.2, both showed the time
  the mount started.) Outside a writable anchor,
  write bits are taken away. `chmod` and `touch` set them on the file in the work
  directory, copying it there first if it's only what the anchor had, all of it
  before an mtime's set, so filling it in doesn't move the mtime. The owner can always
  read and write a file in the work directory, since the mount must, so a mode that
  takes that away (0400, say) is kept as 0600. Only permission bits are kept, never
  setuid, setgid or sticky. A directory's mode, a symlink's, and owners aren't kept.
- **Directories' mtimes** (since 0.12.6). A directory's mtime is when something in it was last made,
  removed or renamed, or when it was set with `touch`. Writing to a file in it doesn't
  move it, nor does opening one to write, though that copies the file into the work
  directory. The time shown is the work directory's, if it has one for that path, and
  otherwise the one the directory's block says, so it's the same on every machine once
  it's committed. One that has never changed since 0.12.6 says none, so it shows what
  its import said, or 1970, as a file does.
- **Removals** are recorded as **marks** on paths. Each mark that takes away something
  the anchor had is logged with the process that asked for it, by name and pid
  (`<anchor>: <path> marked gone, as <name> (pid <pid>) asked`). Anything the anchor had that it no
  longer shows, because it was removed or renamed away, is marked either as gone or as
  being a block already in the soup. Renaming something large therefore copies nothing.
  Marks last only till the next commit, which takes them in: what it imports is what
  the work directory is laid over from then on. A mark left after that could hide what
  it marks once the file over it went, which is likely how six of this wiki's pages
  went on 2026-12-06 (saving by renaming a new file over an old one marks the old one
  gone beneath it).
- **Moving between anchors** is a rename too. The whole mount is one device, so
  nothing requires `EXDEV`. What's moved is put where it's going, then removed from
  where it was, and its anchor's history keeps it:
  - Something the anchor had, with nothing changed under it, is a mark naming its
    block, so nothing is copied. A mount point inside it stays a link.
  - A file or symlink in the work directory is moved into the other anchor's work
    directory. It still backs the blocks it was committed as, so if it's written to
    before its new anchor commits, what it was is kept first.
  - A directory goes entry by entry.
  - Something that's open for writing moves too, and whatever's writing it goes on
    writing the same file, now in the other anchor (since 0.20.1). It's that anchor
    that waits for it to be closed before committing it. Until then this failed with
    `EXDEV`, which `mv` copies around but trash doesn't: an app that saves a note
    and trashes it at once, as Obsidian does, may still be counted as writing it,
    since a file's close reaches the mount a moment after the app's done.
- **Hard links** give a file or symlink a second name, in the same anchor or another,
  so `mv` and `cp -a` can move or copy trees that contain them. The new name is what
  the file is now: a mark naming its block if the anchor had it, or if it's a file in
  the work directory still just what it was committed as (its fingerprint unchanged,
  and not open to write); otherwise a copy, after any part still to be copied from the
  anchor. A file under `cid/` or `tags/`, which is a block and nothing more, is linked
  by a mark naming that block too (since 0.22.18; before, `ln` from there failed with
  `EPERM`, and only `cp` worked).
- **Copies** with `cp` name blocks the same way. `cp` asks the kernel to copy a file
  (`copy_file_range`), and the mount answers a copy of all of a file the soup has, as
  above, to a new empty file, by marking the new path with its block: nothing is read
  or written. The handle `cp` has open stays an empty file of no path, read from the
  block, until something writes to it, when the file is copied out to be written to,
  like any file the soup has. Any other copy, of part of a file or of one changed since
  it was committed, is read and written, 8 MiB at a time. The soup doesn't pretend a file
  is mutable on its own: the names don't share later writes, so each counts one link.
  To share writes, make the file an anchor first (`hk fs anchor`): a hard link to a
  file anchor is a mount point, so whatever the anchor is set to shows under both
  names. (A directory anchor is linked live with a symlink to `/anchors/<anchor>`,
  as the kernel takes no hard links to directories, or with `hk fs ln --anchor`,
  below.) A directory is linked with `hk fs ln`, as the kernel won't pass `ln` of one
  to the mount. A link in a served anchor fails with `EPERM`.
- **Committing.** When a commit is due (see [[#Committing]]), the overlay is imported:
  the work directory is imported in place, like any mount, rebuilding only the
  directories above what changed, exactly as the importer builds them. The anchor's new
  value is what `hk add` would produce from the tree as it is now (including hidden
  files), but with each file's mode and mtime, and each directory's mtime. A directory's
  block is given a new mtime only when the names in it are other than they were, or when it's
  been set to an earlier one, as `cp -a` and `rsync -a` do once they've copied everything. So a temporary file that comes
  and goes moves the time shown here, but doesn't make a new version, and nor does
  `touch` alone. A burst of changes, such as an editor saving, produces one set. A file
  that hasn't changed since it was last committed isn't read again. Its fingerprint
  (size, mtime, inode) still matches the one taken when it was imported, and the
  ranges recorded for it then are, in order, the leaves of what the anchor has at
  its path. A block that appears in the file more than once, as the padding in a disc
  image does, has only one range recorded, so the ranges can't say where else it is.
  What such a file was imported as is recorded beside them, and it isn't read again
  either. So the anchor keeps the leaves it had, under a root said again if its
  mode or mtime changed. Only new or changed files are read,
  however much the work directory holds.
- **Folding** (off since 0.5.12, outside tests, till it's found what dropped six of
  this wiki's pages from the first commit after a mount that folds started). Once a
  commit is in, what's committed leaves the work directory: each
  file that's just what the anchor's new value has at its path is moved into the
  shards as it is, to be [[Storage|kept whole]], or copied out if it's too small to
  keep whole (64 KiB or less), and the mount shows it from the anchor's value from
  then on. Symlinks and directories left empty go too. So the work directory is a cache of what's yet to be
  committed: it holds only what's changed since the last commit, files open for
  writing (they go at a commit after they're closed), and what the rules skip. A file
  is told to be what the anchor has as an unchanged file is (above), without reading
  it; one with the same block twice, as a sparse file has, is read to be told so if
  it's 64 MiB or less, and a bigger one stays. It's
  done a moment (50 ms) at a time, holding the mount's lock on changes only meanwhile,
  and stops if anything's written meanwhile, till the next commit.

  Writing to a file that's left opens it in the work directory again, copied from what
  the anchor has as it's used (see above); a file of 1 MiB or less is copied whole as
  it's opened.

### Keeping old versions

After a file in the work directory has been committed, and until it's folded out (see
above), that file *is* the storage for its blocks (they were imported in place). So
before the file is changed, those blocks are preserved elsewhere. This way every value
the anchor has ever had stays complete, while the current value is stored only once.
History therefore costs only what changed. What happens depends on the change:

- **Moved**, within the anchor or to another: the file is still what it was, and it's
  recorded at its new location. Nothing is copied.
- **Removed, replaced or emptied**: the file is moved as it is into the shards (the
  repo's directory of block files), to be [[Storage|kept whole]], the same way
  `hk add` keeps a large file, without copying anything. The same is done with
  everything left in the work directory when the anchor is released (see
  [[#In step with what's set elsewhere]]). A file is copied instead if it's too small
  to keep whole (64 KiB or less), is on a different filesystem from the shards, or is
  open for writing (which would write into the kept copy).
- **Written to or truncated** in place: its blocks are **moved out**, that is, copied
  into blocks of their own.

Blocks that are moved out go to the [[Storage#Deltas|delta store]], stored whole. The
previous version of the same path is then turned into a **delta** on the new one, part
by part at the same offsets. This is how git keeps history: the newest version that was
written over is stored whole, and each older version stores only how it differs. The
anchor's history records which version came before. The deltas are computed by the
committer's thread, not by the thread doing the writing.

An anchor's value can also be a single file. Editors commonly save by writing a
temporary file next to the original and renaming it over the original, so the
`anchors/` directory accepts loose files, which become the anchor when renamed over it.

Unmounting commits whatever is left. Mounting again commits whatever an interrupted
mount didn't. That happens on the committer's thread, the way any commit does, while
the mount already serves. A lot left uncommitted would otherwise keep every access
to the mount waiting until it was all in.

## Threads

The filesystem handles eight requests at a time, so that a request that's fetching a
block or waiting for the database doesn't hold up the others. Anything that changes
something still happens one at a time; only reads proceed alongside it. As a result:

- A file that's open for reading keeps its contents when it's replaced, whether or not
  any of it had reached the work directory yet.
- A file saved by renaming over it always exists, and is always one complete version.
  Rename replaces what's there without removing it first. The old inode is
  distinguished from the new one, so nothing read through the old one ends up in the
  page cache (the kernel's cache of file contents) among the old file's data.
- A file opened for writing is recorded as partial before it's created, so it's never
  read with holes in it.
- An open file follows its path. If it's renamed, or a directory above it is renamed,
  it's still the file that gets filled, kept and committed, at its new location. If
  it's replaced or removed, it no longer has a path or belongs to an anchor, like any
  unlinked file. Whoever has it open can still read all of it (copied as it's read),
  and doesn't need to sync it for the anchor to be committed.
- A commit holds the same lock that changes take, from the point where it sees that
  nothing has changed until what it committed is known to be in place. It doesn't wait
  for the lock, because a change in progress might itself be waiting for the commit's
  transaction. If a change is underway, the commit steps aside and tries again later.
  Otherwise the change could replace content that was being committed without a copy
  being preserved.

The kernel locks a directory during a create or rename. So while one of those waits for
the database, new lookups in that directory wait too. Files that are already open, and
other directories, aren't affected.

The script `scripts/mount-stress.sh` checks all of this through a real mount.

## Committing

An anchor that has been written to is committed when its changes are **whole**,
**quiet** and **paced**:

- **Whole**: none of its files is open with writes made since it was last synced. A
  closed file counts as whole. An application calls `fsync` (a request to save to disk)
  once what it has written is consistent, as a database does after each transaction, so
  a database that stays open is committed too. Renames and removals are atomic and
  don't count against this; removing a journal file doesn't delay a commit.
- **Quiet**: nothing has been written for 1 s, so that a burst of writes becomes one
  set.
- **Paced**: the anchor's **wait** has passed since its last commit. Being quiet for a
  sixtieth of the wait is enough instead, as what's left alone is likely done with. If
  the writing never pauses, it's committed once it has gone on for the wait, or for 5 s
  if that's longer.

The wait follows how many commits the anchor has had lately (since 0.17.3). Each commit
adds one to a count, which fades to about a third in 2 h, and the wait is the count
cubed, times 8 ms:

| Count | Wait | Quiet that's enough |
|---|---|---|
| 5 | 1 s | 1 s |
| 10 | 8 s | 1 s |
| 20 | 64 s | 1 s |
| 30 | 3.6 min | 3.6 s |

So the wait shrinks all the while the anchor isn't being committed, and nothing has to
set it back. Something written without a pause settles where it's committed as fast as its
commits fade, at one about every 4 min, or some 400 a day. Someone saving now and then has
each save committed within seconds, and after hours of it within a minute or so.

Commits that a command asks for (see [[#From outside: `hk fs`]]) don't count. A rule's
`pace=` is the least time between commits, whatever the wait. The mount reports when the wait
grows past a minute, and when it's under 10 s again.

Before 0.17.3 the pace went up and down by steps, from 5 s to 10 min. Ten saves in a
few minutes could put it at 2 min, and it took 21 min left alone to go down one, while what was
written every few seconds with pauses between never slowed at all.

A file is never committed while it's half written. If the anchor is written to while
it's being imported, nothing is set, and it's committed once it's whole again.

## In step with what's set elsewhere

An anchor may be set by other devices while this mount has a work directory for it. The
work directory records what the anchor was when it was last committed, so on its own it
would hide anything set elsewhere since then, or undo it at the next commit. To prevent
this, each overlay records its **base** in the table `overlay_bases`: the value that its
work directory and marks were last in step with, along with the sets that gave that
value. An overlay created before bases existed is assumed to be based on the last set
this device signed.

When the anchor's value no longer matches its base, the mount brings itself up to date
within about a second, and before anything in the anchor is changed, so that an edit is
measured against what the mount was showing. It waits, however, while a file in the
anchor is open for writing or not yet committed. The steps are:

1. The contents of the work directory are imported on top of the **base**. If that
   changes anything, it's set, replacing only the base's sets. This creates a fork with
   whatever has been set since, which
   [[Anchors and Names#Forks and merges|merging]] settles, using the base as the common
   ancestor; it's a conflict if the same file changed. The mount shows each other
   version of a conflicted name next to it (see [[Anchors and Names#Conflicts]]). Those
   extra versions aren't stored; anything committed over them omits the ones left
   untouched, and records which conflicts were resolved by keeping the current version.
2. The contents of the work directory are preserved, moved whole into the shards, so
   that every version stays complete.
3. The work directory is renamed aside and removed, and its marks are discarded. What
   the [[Rules]] skip (partial downloads such as `*.part`, by the soup's first rules) is
   never committed, so it's moved out first, to `.kept-<anchor>` beside the work
   directory, and back after (since 0.23.5; before, it went with the rest: ten partial
   downloads were lost so on 2026-12-29). A mount that ends partway through puts it back
   when it next starts.
4. The base becomes the anchor's current value.

Each step can be restarted if the mount ends partway through. The result is that the
mount shows the anchor as it is, just like every other node. A set made by another
device while a file is open for writing appears once the file is closed.

A commit also performs step 1 whenever the anchor has moved on from its base, so it
never replaces something it didn't see.

## Work directories: `hk overlay`

The `work/` directory holds what's changed of each written anchor's files since it was
last committed, and what's committed but can't be folded out yet (see
[[#Writing: overlays|Folding]]). Each such file is the only copy of what it
holds; everything else, every earlier version included, is stored in the soup.

`hk overlay ls` lists each work directory with its number of files and its size on disk,
and these facts:

- whether the root as it is now names its anchor, through mount points (`named`);
- whether a keep targets the anchor itself (`kept`; an anchor named by the root doesn't
  need this);
- whether it's behind what's been set elsewhere; and
- whether it's in the process of being released.

It then lists anything in `work/` that isn't an overlay this repo knows about. When the
mount starts, it reports in its output anything that may not need to be there: work
directories for anchors that nothing names or keeps, and items that aren't overlays. It
only reports them.

`hk overlay rm <anchor>` releases an anchor's work directory, as the mount does when it
falls out of step (above): its contents are committed, preserved whole with the
anchor's other versions, and the directory is removed. If a mount is running, the
command leaves a file `work/.let-go-<anchor>`, and the mount does the release once
nothing in the anchor is open or waiting to be committed. Otherwise it happens
immediately. Afterwards the anchor is simply what it is, as everywhere else. Anything
that no keep or anchor holds, and nothing links to, is eventually collected, like
anything that has been let go of. Writing to the anchor again recreates its work directory.

An anchor that has been let go of (`hk anchor rm`) is never committed again, since a
commit would set it, and so hold it again. When the mount next commits it, as it does
every overlay when it starts, it removes the anchor's work directory if that is empty,
along with its record of the overlay. If the directory still holds files, the mount
leaves them where they are and says so, for you to move out.

## From outside: `hk fs`

The `hk fs` commands work with paths as the mount shows them, but without going through
the mount. A path may be:

- a path under a running mount, absolute or relative to the working directory (the
  mount is found among the kernel's mounts whose source is `holokeep`); or
- if it's not under any mount, a path within the soup itself: a name in the root
  anchor, or `anchors/<anchor>/…`.

Paths are followed through mount points, so the item at a path is found in the anchor
whose directory names it, which is where the mount would write it.

Each `..` in a path removes the name before it, as Plan 9 reads paths: by the names
given, not by where a link along the way leads. That's also how the mount handles `..`
from a mount point: it goes back the way it came. So `hk fs stat ../notes` works from
anywhere in the soup, and a path whose `..` goes above the soup's top is refused.
(Before 0.8.23, any `..` was refused.)

Other commands take these paths too, wherever they ask for a block or an anchor
(since 0.8.24): `hk cat`, `get` and `refs`, `hk tag`, `keep`, `same` and `public`,
`hk dag export`, `fetch` and `health`, `hk block get` and `where`, `hk volume copy`,
`hk anchor`, `hk overlay rm` and `hk serve`. A path names what's there, so a mount
point names what its anchor is, while a command that asks for an anchor takes the
anchor itself. `hk tag --anchor` tags the anchor instead, which stays the same through
every edit, rather than the folder's current contents, which a tag would be left on
after the next edit. Anything with a `/` in it is a path, since a CID never contains
one, so `./<name>` names a file whose name could be read as a CID. A thin client has
no soup of its own to look a path up in, so it takes CIDs only. If nothing is found at
a path, a command asks a running mount to commit what's written, as `hk fs` does
(below), and looks again (since 0.22.9): so `hk tag add` of a file written a moment
ago finds it, where before it said nothing was there.

`hk fs` reads what's committed. So that it sees what the mount shows, it first asks a
running mount to commit what's been written: it leaves a `.commit-now` marker in the
work directory and waits up to 10 seconds for the mount to remove it. The mount commits
everything that's whole at its next tick (every 250 ms), whatever pace an anchor that's
written to often has slowed to (see [[#Committing]]). A file still open with writes not
yet synced isn't whole, so it waits.

- `hk fs stat <path>…` reports the anchor the item is `within` and its location there
  (`at`), or `anchor` if it's an anchor's top; its CID and kind; for a mount point, the
  `anchor` it names and that anchor's current value (`which is`); what's said of it (its `note`, where it's
  `from`, and any other attribute by name, see [[Claims#Attributes]]); and its tags.
  (Before 0.12.11, `within` was `anchor` and a mount point's anchor was `mounts`.) It
  reads what's been committed, after asking the mount to commit (above). It also
  accepts `machines/<name>/…`, as `anchors/<anchor>/…` of that machine's anchor, and
  `cid/<cid>/…` and `tags/<tag>/<name>/…`, which belong to no anchor until a path
  passes through a mount point, so only then does it report one. Under `cid/` and
  `anchors/`, a short name does as well as the whole CID, as in the mount. `--copies` adds how safe the data there is, as
  reported by `hk dag health` (see [[Replication and Retention#Checking]]), and `--ask`
  also asks other members.
- `hk fs rm <path>…` unlinks each path from the anchor that names it, removing a
  directory whole. It makes one set for each affected anchor, naming all of the
  anchor's heads. The new value is built like an overlay, with each path marked as gone
  and no work directory (`Catalog::edit_value`). So nothing under a removed directory is
  read, however large it is, whereas `rm -r` through the mount has to list and unlink
  everything, because POSIX (the Unix standard) won't remove a non-empty directory. All
  other names are kept, including dotfiles. What the removed items held is collected only
  once nothing else keeps or references it (see
  [[Replication and Retention#Garbage collection]]). Unlinking a mount point leaves its
  anchor unchanged, still holding what it is and was until `hk anchor rm` lets it go. The anchor itself can't be unlinked, only a mount point that refers
  to it.
- `hk fs anchor <path>` turns the item at a path into an anchor of its own, set to that
  item, and puts a mount point to it where the item was. The item is then versioned, kept
  and shared separately. The command prints the new anchor.
- `hk fs ln <from> <to>` gives the item at a path another name, as `ln` does for a file,
  but for a directory too, and from anywhere: a path of an anchor, `anchors/<anchor>`, or
  `cid/<cid>/…` and `tags/<tag>/<name>/…`. If `<to>` is a directory already there, the
  item is named inside it by its own name. It makes one set of the anchor `<to>` is in,
  and prints what it named. (Since 0.23.2.)
  - An anchor, or a mount point, is linked by its anchor, as a hard link to one is
    (above): a mount point of it, so a change through either name shows through both.
  - Anything else is named as it is now, by a mark naming its block: nothing is read or
    copied, however big. From then on the two names are apart, as two copies are, the
    meaning a hard link has in the soup (above).
  - With `--snapshot`, an anchor or mount point is linked this way too, as what it is
    now (since 0.23.3; before, by its CID from `hk fs stat`: `hk fs ln cid/<cid> <to>`).
  - With `--anchor`, a folder within an anchor is linked by anchor too: it's first made an
    anchor of its own, as `hk fs anchor` does, mounted where it was as well, and
    `hk fs ln` says so on stderr. Something under `cid/` or `tags/` has no anchor to
    follow, so `--anchor` refuses it.
- `hk fs log <path>` lists each version of the item at a path, oldest first. Each entry
  is a set of the naming anchor that added, changed or removed the item, with the time,
  the keys that signed the set, what the item was then (a CID that `hk cat` can read) and
  its size, with heads marked. Sets that only changed other names aren't listed.
  - A set comes after the sets it names as replaced (`prev`). So a set that simply takes
    one side of a fork, as a merge's set does, counts as no change. A set from an older
    build comes after the set before it.
  - The log of a path that no longer exists is found through its directory. The log of a
    mount point is its anchor's log: every set that changed the anchor at all.
  - Only the anchor that names the path is consulted, because a mount point connects a
    name to an anchor, not to the anchor's contents. So editing a file only sets the
    anchor containing it. Anchors above only affect what the path refers to when a mount
    point is moved.
  - A version that isn't present, such as one never fetched or one already collected, is
    listed as `not here`. A file moved within the anchor shows as a removal and an
    addition.

The mount treats changes made by these commands like any set made elsewhere (see
[[#In step with what's set elsewhere]]). If the mount has nothing of its own to commit
for an anchor, it shows the anchor as newly set. If it does have uncommitted changes, it
commits them as a fork of the new set, which merging then resolves.

Source: `src/mount.rs`, `src/mount/write.rs`, `src/store/overlay.rs`, `src/store.rs` (`preserve_in_place`), `src/fs.rs`, `src/machine.rs`.
