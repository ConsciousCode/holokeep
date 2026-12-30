A **claim** is a small dag-cbor block that says something about other
blocks, which are called its **targets**. For example, a claim can say
that its targets are tagged, that they should be kept, what an anchor's
value is now, or who vouches for them. Blocks never change, so claims are
how Holokeep expresses everything that does change, and every relationship
between blocks.

## Encoding

A claim is a map in canonical dag-cbor (the one standard way of writing
that data), with the claim's type stored in the map under the key `claim`.
The `target` field is a **set**: it's written as an array sorted by CID
bytes, with no duplicates. This means that two people who make the same
claim produce exactly the same block.

A map that has any other key, unsorted targets or a non-canonical encoding
is not a claim. Holokeep stores it as ordinary data.

The table lists each type of claim. Every claim has the fields `claim` and
`target`; the second column lists the other fields. In the type notation, a
`Link` is a CID, and `[Link]` is a list of CIDs.

| Type     | Fields (besides `claim`, `target`)                                                                        | Meaning                                                                                                                                                                                                                                                                                                                                                                                 |
| -------- | --------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `group`  | `into: Link`, `n: int` (omitted if 0)                                                                                              | The targets belong to the group `into`. If `into` is a raw identity CID (one that holds its bytes inside itself), the group is a simple tag, and those bytes are its name. `hk tag add <name> <cid…>` makes those; `hk tag add --cid <tag> <cid…>` makes one into any block (as do `rm` and `find`). Each target can also be a path of the soup, and `--anchor` tags the anchor a mount point names. `n` counts which time this is that they've been tagged so, as a keep's does (since 0.13.0: before that, a tag taken away could never be given again). |
| `keep`   | `n: int` (omitted if 0), `copies: int` (omitted to use the mesh's own setting), `on: [Link]` (device keys; omitted if none) | Keep the targets and everything they link to. (Older builds could also give a `beyond: [Link]`, where the keep's reach stopped; this build doesn't read a keep that has one.) `n` counts which time this is that they've been kept; it's needed because a tomb (a retraction) is permanent, so keeping something again takes a different claim. `copies`, which is at least 1, says how many failures it should take to lose the data. It applies to the blocks for which this is the nearest keep, and to anchors under them that no keep of their own targets (see [[Replication and Retention#A block's target]]). `on` makes it a pin: each device it names holds a copy (see [[Replication and Retention#Pins]]); such a keep never dissolves. |
| `set`    | `value: Link`, `at: int`, `prev: [Link]` (omitted by older builds), `wrote: [bytes]` (omitted when empty), `for: Link` (omitted for the signer's own view) | The targets, which are anchors, have the value `value` as of the time `at` (in seconds since the epoch). This set replaces the earlier sets listed in `prev`; an empty list means it replaces none. `wrote` lists paths under `value` that this set wrote even though they hold the same content as before, which happens when a conflict is resolved by keeping its latest version. Each path is names joined by `/`, and the list is sorted with no duplicates. `for` names a user: the set is for that user's view of the anchors, and it counts there if that user has let the signer write the view (see [[Grants#Grants on anchors]]). See [[Anchors and Names#Forks and merges]] and [[Anchors and Names#Conflicts]]. |
| `tomb`   | none                                                                                                      | Retract the claims that are its targets.                                                                                                                                                                                                                                                                                                                                              |
| `sign`   | `by: Link`, `at: int`, `prev: Link` (omitted for the first), `sig: bytes`                                 | The key `by` vouches for the claims that are its targets. See [[Keys and Users]].                                                                                                                                                                                                                                                                                                     |
| `device` | none                                                                                                      | The target keys act on behalf of whoever signs this claim. When a user's root key signs it, it's a certificate for a device.                                                                                                                                                                                                                                                           |
| `user`   | `next`: the hidden name of the key to succeed the root                                                  | A user's first event. The target, a single root key, signs it; the user is named by the claim's sha2-256 (see [[Keys and Users#Devices and users]]), and `next`, a key's hidden name (the sha2-256 of its public key), is the one a rotation must be signed by. Made once per user, and never withdrawn. Repos of 0.4 may hold a `next` claim, which this replaced, and which is kept but read as nothing. See [[Keys and Users#The next key]]. |
| `rotate` | `key`: the new root; `next`: the hidden name of the key to succeed it                            | A rotation of a user's root. The target, a single root event (the first event or a rotation), committed to `key`, which signs it; a second rotation from the same event voids both. Never withdrawn. See [[Keys and Users#Rotating]]. |
| `lost`   | `at: int`                                                                                                 | The targets couldn't be found as of the time `at` (in seconds since the epoch). See [[Replication and Retention#Lost blocks]].                                                                                                                                                                                                                                                         |
| `grant`  | `on: Link` (omitted for the mesh), `add: [string]`, `del: [string]` (each omitted if empty), `stands: [Link]` (omitted if empty), `prev: [Link]`, `until: int` (omitted if it never expires) | The targets gain the commands (permissions) listed in `add`, until the time `until` if the claim has one, and no longer hold those listed in `del`. This applies after the earlier grants listed in `prev`. A grant is never dissolved (see below). See [[Grants]]. |
| `same`   | `as: string` (omitted to compare by each codec's data model)                                              | The targets, of which there are at least two, are the same thing when read in the way `as` names (the *lens*). A `same` claim is never dissolved. See [[#Same]]. |
| `public` | `mode: string`, `n: int` (omitted if 0)                                                                   | Anyone may have the targets and everything they link to. `mode` is `serve` or `announce`. `n` counts which time this is that they've been made public, because a tomb is permanent. See [[#Public]]. |
| `name`   | `name: string`, `n: int` (omitted if 0)                                                                   | The device whose key is among the targets is called `name`. The targets are the key and its certificates. `n` counts which time this is, because a tomb is permanent. See [[#Names]]. |
| `attr`   | `name: string`, `value`: text, bytes, an integer or a `Link` (omitted to take the attribute away), `at: int` (omitted if no one said it), `prev: [Link]` (omitted if empty) | The targets' attribute `name` is `value`, in place of what the attrs listed in `prev` say. `at` is when it was first said, in seconds since the epoch. See [[#Attributes]]. |

Here are some examples. They're shown as dag-json so they're readable; the
note in parentheses after each is not part of the claim.

```json
{"claim": "group", "into": {"/": "bafkqablnovzwsyy"}, "target": [{"/": "bafkrei…"}]}   (tagged "music")
{"claim": "set", "at": 1793750400, "target": [{"/": "bafyqag…"}], "value": {"/": "bafybei…"}}
{"claim": "keep", "target": [{"/": "bafybei…"}]}
{"claim": "keep", "copies": 1, "target": [{"/": "bafyqag…"}]}   (made again easily: one copy)
{"claim": "keep", "on": [{"/": "bafzaaj…"}], "target": [{"/": "bafybei…"}]}   (pinned on a device)
{"at": 1793750400, "claim": "lost", "target": [{"/": "bafkrei…"}]}
{"as": "unixfs", "claim": "same", "target": [{"/": "bafkrei…"}, {"/": "bafybei…"}]}   (a file and its whole multihash)
{"claim": "public", "mode": "serve", "target": [{"/": "bafybei…"}]}   (anyone's who asks, unannounced)
{"claim": "name", "name": "theseus", "target": [{"/": "bafzaaj…"}, {"/": "bafyqah…"}]}   (a device's key and its certificate)
{"claim": "derive", "by": "pandoc", "from": [{"/": "bafkrei…"}], "target": [{"/": "bafybei…"}]}   (what something was made from)
```

A node running an older build doesn't know the `copies` field, so it
treats a keep that has one as ordinary data rather than as a keep; builds
before 0.19.0 do the same with `on`. The same
applies to `lost` claims, `grant` claims, sets with a `for` field, and
`same`, `public`, `name`, `attr` and `derive` claims, and groups with an `n`.

## Dissolved and precipitated

Claims are meant to be numerous and tiny, often smaller than a hash. So
Holokeep stores them in one of two ways.

- A claim **dissolves** if it has exactly one target and encodes to at
  most 128 bytes. Its CID is then a dag-cbor *identity* CID, which contains
  the whole claim: the CID *is* the claim. Anyone can name such a claim
  without hashing it. A store keeps it as database rows with no multihash,
  and finds it by what it says.
- Any other claim is **precipitated**: it's stored as an ordinary dag-cbor
  block named by its sha2-256 hash.
- A `sign` claim never dissolves. (`grant` and `same` claims never dissolve
  either, as the table says.)

For scale, a tag named `music` with one target is 80 bytes, and a tomb
retracting it, which contains the whole claim, is 109 bytes. Tags with
names up to about 70 bytes dissolve. Their tombs dissolve with names up to
about 24 bytes.

## Semantics

- **Retraction is all or nothing.** A tomb can't remove one target from a
  claim that has fifty. For this reason claims are normally made one
  relationship at a time. A claim with several targets is a batch,
  equivalent to the combination of the single-target claims. To retract one
  relationship from a batch, you tomb the whole batch and make single claims
  for the relationships you want to keep.
- **Tags combine.** The targets of all claims with the same `into` add up.
- **A set replaces the sets it names.** An anchor's value is given by its
  **heads**: the counting sets that no other counting set replaces. If there
  is more than one head, their values are merged (see
  [[Anchors and Names#Forks and merges]]). Every set remains, even after
  another replaces it, so the anchor's history comes for free.
- **Tombs take effect immediately.** A claim that a tomb targets stops counting
  at once, but stays stored, dissolved or not, until it's collected: revoking
  the tomb's signer before then brings it back. The tomb goes after it. See
  [[Replication and Retention#Collecting claims]].
- **Which claims count.** Once a repo has a user, a claim only *counts*
  (has any effect) if it's signed by a key that the user has authorized. A
  tomb, likewise, only retracts anything if it counts. Unsigned claims, and
  claims signed by strangers, are stored as data but have no effect.
- **Claims travel with the claims about them.** When a claim is sent, its
  signatures and tombs are sent with it, along with the signatures and tombs
  of those, to any depth.

## Attributes

An **attribute** is something said of a file, folder or anchor by name: a
note, where it came from, or anything else. An `attr` claim says it (since
0.13.0).

- **Names are extended attributes' names**, without their `user.`. So the
  mount shows `xdg.comment` as `user.xdg.comment`, and whatever a program
  sets there is kept. Two have names of their own on the command line: a note
  is `xdg.comment`, and where a file's from is `xdg.origin.url`, as
  freedesktop.org names them. Names that start with `hk.` are for what a
  machine worked out, and can't be set by hand; they aren't said again of a
  file's new contents when it's edited, as they may not be so of them. A
  standing job says what it made of each file as `hk.`, its name and theirs
  (see [[Jobs#On each file]]).
- **It's said of contents, not of a path.** A note on a file is there under
  every name the file has, in any folder. Files saved separately with the same
  contents are different blocks, as each has its own modification time, but
  they have the same leaves, so a note on one is a note on each.
- **It follows a file through edits.** When an anchor is set, its old value is
  compared with the new one. Wherever a path has something else now, what was
  said of the old contents is said again of the new, by a new claim whose
  `prev` names the old one. The same goes for folders, whose contents change
  with every file in them. A file that's renamed and edited before either is
  committed isn't recognized, so its note stays with the old contents.
- **Even when it's heard late.** A note or tag another device gave a file may
  reach this one only after the file was saved over here, when there was
  nothing yet to carry. So each node looks through the signs other devices
  make, a batch at a time sized to hold its loop about 100 ms. Wherever what
  they said is of contents that are only an older version, wherever they're
  named, it's said again of what's at that path now, as it would have been in
  time (since 0.23.6). What a machine worked out, and `mime:` and `ext:` tags,
  set nothing going.
- **Another file's note isn't overwritten.** If the new contents already have
  that attribute, from a claim the old one doesn't descend from (as when a
  noted file is copied over another), they keep their own.
- **Each attribute has one history.** A new claim names in `prev` the ones it
  replaces. It only replaces them for the same contents: an older version keeps
  the note it had. Taking an attribute away is a claim too, with no `value`,
  rather than a tomb. If two machines say different things without knowing of
  each other, both stand, the latest first, until one is said again.
- **Anchors have their own.** At an anchor's top, or a mount point, an attribute
  is the anchor's, which stays the same through every edit. A folder that's made an
  anchor of its own takes its note along.

**Tags follow files too.** A tag on the old contents is given to the new ones.
The old contents then lose it, unless they're still somewhere in the soup;
otherwise `tags/` would list a file once for every time it was saved. Tags that
start with `mime:` aren't given to the new ones, since they describe the
contents: the new ones get their own (see [[Importing]]).

```
hk note <path> <text>              # say something of it, in place of what was
hk note <path> --rm                # or no longer
hk note <path> --from <url>        # say where it's from
hk attr ls <path>                  # everything said of it
hk attr get <name> <path>          # one thing said of it, whole
hk attr set <name> <path> <value>
hk find <word>…                    # what's in the soup with every word in its
                                   # path, notes or tags, or in its text
hk find "two words"                # words in a row
```

`hk find` looks through everything in the soup as it is now, including anchors
and kept folders that are mounted nowhere. Every word must match, and at least
one must match the thing itself rather than only a folder above it. What
matches by a note is listed first.

What's kept loose is found too, under `cid/<cid>`, by what's said of it, but not
a kept older version of something, as an edit leaves: that would list every file
once for each time it was saved. Something taken out of the soup and kept itself,
all of whose names are gone, is no older version of anything, so it's found, by
what it was called as well (since 0.22.18): `cid/bafk… (was personal/old.md)`.

After those come text files that have every word in their first 64 KiB, marked
`(in its text)`: the hundred that have them most, best first. In text a word must match
whole, so `rhub` doesn't find `rhubarb`, though it does in a name. Each machine finds
only the text it has indexed itself (see [[Importing]]).

## Derive

A `derive` claim says that its targets were made from the things in `from`, all of
them together: a PDF from its Markdown and pictures, a transcript from a recording.
`by` says how, if given.

```
hk derive add <made> <from>… [--by <how>]
hk derive ls <path>                # what it was made from, and what was made from it
hk derive ls --stale               # everything made from what's changed since
hk derive rm <made> [<from>…]      # take it back
```

`run` says it for you:

```
hk derive run [--by <how>] <command>…     # as: hk derive run pandoc a.md -o a.pdf
```

It runs the command, and the mount notes which files of the soup its processes open.
When it's done, each file it wrote is said to be made from the file read by the process
that wrote it, if that read **only one**. If it read none itself, as at the end of a
pipe, it's from the one file the whole command read. `by` is the name of the program that
wrote it, unless you give another; the rest of the command line isn't kept, as it may
hold a password. It tells you what it said, and what it didn't and why:

- What read several files is left for you to say with `hk derive add`, as some may be
  only settings. They're listed.
- What's changed in place, as by `sed -i`, isn't from anything else.
- Nothing is said if the command fails, nor of an empty file, nor of a copy, which is the
  same block.
- Only what's read and written through a mount on this machine is seen. Files outside the
  soup aren't, nor is work handed to a program already running.

Like a note, it's said of contents, but it isn't said again of what replaces them. If
you edit the Markdown, the PDF is still made from the Markdown as it was, so it's listed
as `changed since`, and `--stale` finds it. Make the PDF again and say so again, and
it's up to date.

`hk shell`, naming no machine, runs your own shell and watches every command you type in
it the same way. It signs nothing: what each command made is kept in a list on this
machine, `seen.db` in the repo, which is never sent anywhere.

```
hk shell                                  # your shell, till you exit
hk derive seen [<path>…]                  # what was made, and from what
hk derive seen --sign <path>…             # say so, as `hk derive add` does, of these and what's under them
hk derive seen --forget <path>…           # take them off the list
```

- What a program made after reading several files, up to 20, is listed as `from any of`
  them. It isn't signed by `--sign`: use `hk derive add` with the right one. Above 20,
  it's a build, and isn't listed.
- What's written by the shell itself, as by `echo`, isn't judged, nor is anything hidden,
  as in `.git/`.
- A file is listed once it's committed, some seconds to some minutes after. If what it
  was made from was changed before its first commit, it isn't listed, since the contents
  it was made from were never kept.
- Whether the command failed isn't known, as only the shell is told.

It only says where something came from. It doesn't keep the source, so deleting the
source is still up to you, and nothing is made for you: no command is run when a source
changes. `hk fs stat` shows both directions, as `made from` and `made into`.

## Same

A CID's codec says how to decode a block, but not what the block means. For
example, the root block of a UnixFS file (UnixFS is the IPFS file format)
decodes as a dag-pb node. The *file* is what you get by reading that node
and the blocks under it according to the UnixFS rules (the UnixFS ADL, or
"advanced data layout").

So a `same` claim names a way of reading its targets, called a **lens**,
and says that the targets read the same through that lens (see [[Views]]). These
are the lenses:

| Lens | Reads | So these are the same |
|---|---|---|
| none (called `data` by `hk same`) | Each codec's data model: a raw block reads as its bytes | One value encoded in dag-cbor, dag-json or dag-pb; a raw block and a dag-cbor byte string holding its bytes; one block named by two hash functions |
| `unixfs` | What the UnixFS ADL reads: a file's contents (a raw block counts as a file of its bytes), a directory's entries (each name's CID), a symlink's target | A file, however it's split into chunks or laid out, and the hash of its whole contents, by any hash function; a directory stored as a basic directory or as a HAMT (a sharded directory) |

A hash of a whole file's contents, taken as one raw CID, is called the
file's **whole CID** below. A file's **layout** is the tree of blocks it's
split into.

- **Claims are checked.** `hk same add` checks that the claim is true
  before making it, by reading each target through the lens and fetching any
  blocks that aren't here. A raw target listed beside other targets is
  checked by comparing its multihash with the contents the others read as,
  so the raw block itself needn't be here. This matters because a kept
  file's whole CID names no block that anyone can fetch. Above 64 MiB, this
  kind of check only works with sha2-256.
- **It's an equivalence.** "Same" is symmetric and transitive, so claims
  with the same lens join up: `hk same ls` lists everything that's the same
  as a block, everything that's the same as those, and so on. Different
  lenses don't mix: two layouts of the same file aren't the same dag-pb
  node. Membership is tracked by CID rather than by multihash, because one
  multihash means different things under different codecs.
- **It says nothing more than that.** A `same` claim doesn't say which
  member to prefer. That depends on the purpose (matching Kubo's output,
  streaming, what's nearby), so preferences are stated elsewhere, by the
  node's policy or by facts about the members. This also means that claims
  can still be combined simply by taking all of them (their union).
- **Similar isn't `same`.** Similarity isn't transitive: a lossy copy of a
  lossy copy drifts further from the original. Different renditions of one
  work (a JPEG made from a PNG, a scaled copy, a translation) belong in a
  `group` for the work, which you create explicitly.
- **Kept files get a `same` claim.** For a file that's
  [[Storage#Placement|kept whole]], Holokeep makes a `unixfs` claim saying
  that the file's whole CID (raw, sha2-256) is the same as the root it was
  imported as. DASL and ATproto (specifications used by the Bluesky
  network) name a file ("blob") by that whole CID, and it's a common
  reference point that any layout can be checked against. When a repo that
  already held kept files is opened, it makes this claim for each of them,
  once, all covered by one signature. Separately, the repo has its own
  record of which roots each kept file is stored for (`shard_roots`), so
  that finding the file's byte ranges never depends on a claim.
- **A whole CID can be read through a layout.** Suppose someone reads a raw
  CID that isn't a block here, such as a kept file's whole CID. If a
  counting `unixfs` claim says it's the same as some layout, the file is
  read through that layout. Holokeep prefers a layout whose root is here,
  and otherwise fetches one from mesh members block by block, checking each
  block against its own CID. `hk cat`, `hk get` and the mount's
  `cid/<cid>` directory all work this way.
- **Checking a whole CID read this way.** `hk cat` and `hk get` hash what
  they write, and fail if the result doesn't match the whole CID; `get` also
  removes the file it wrote. A read of only part of a file, as through the
  mount, can't be checked against a hash of the whole, so it trusts the
  claim on its signer's word.
- **Permission still applies.** What gets fetched is the layout, and this
  account must be allowed to read it. Knowing a file's whole CID doesn't
  give you the right to read the file.
- **Asking other members.** If a member is asked for a whole CID as a block
  and doesn't have it, it answers that it doesn't, and also sends the
  `same` claims that say what the CID is the same as, with their signatures.
  The asking node stores them and, if they count there, fetches the layout
  instead. A thin client (see [[Mesh#Thin clients]]), which stores no
  claims, can't do this yet.
- **Lenses are just names, for now.** A claim with an unknown lens is
  stored, but says nothing that can be checked. A lens could later be given
  as an ADL's code, named by CID, for example as WASM.

```
hk same add --as unixfs <cid> <cid>…   # check, then say so
hk same ls <cid>                       # lens and CID of what's the same
hk same rm --as unixfs <a> <b>         # tomb the claims saying both
```

## Public

Everything is private by default. Blocks belonging to another account are
treated as if they weren't here, and nothing is given to anyone outside the
mesh. A `public` claim changes this: it makes its targets, and everything
they link to (directly or indirectly), available to anyone. The claim has
one of two modes:

| Mode       | Given to whoever asks by CID | Announced                       |
| ---------- | ---------------------------- | ------------------------------- |
| `serve`    | yes                          | no                              |
| `announce` | yes                          | the targets only, like Kubo's `roots` strategy |

*Announcing* a block means publishing a record on the public network (a
provider record on the DHT, its distributed directory) saying that this
node has it.

### What becomes public

- **Only roots are announced.** Announcing every block of a big DAG would
  mean millions of records to republish every day. Someone fetching the DAG
  finds the rest of it from whoever provides the root.
- **An anchor is public as it is now.** If the anchor is forked (has more
  than one head), every head is public, counting the sets of whichever
  accounts count here. Whatever the anchor mounts is public too. Earlier
  values stop being public once the anchor changes. So a public folder is
  simply a public anchor, much as Kubo's `mfs` strategy announces the root
  of its mutable file system (MFS).
- **A group is public according to its current members.** For example, if a
  tag is public, something tagged later becomes public, and something
  untagged stops being public.

### How a node tracks what's public

- **Holokeep stores what's public in units, so it doesn't have to search
  for it.** Each public target, anchor and group is a **unit**. A unit's
  *reach* is everything it links to, according to the stores' indexes of
  links, whether or not those blocks are here. The reach stops short of
  other units, which are recorded as the unit's *edges*. These are the
  tables `public_units`, `public_reach` and `public_edges`.
- A unit is filled in when it's created, and again as blocks arrive. When
  its anchor or group changes, only that unit is walked again. So if you
  publish a soup made of many mounted anchors and then edit one of them,
  only that anchor's tree is walked.
- To decide whether a block is public, the node looks up the units that
  contain it and walks up from them to a `public` claim. There are only a
  few units to walk, however widely the block is shared. The alternative,
  walking up through every link on each request (as is done for guests),
  would let any stranger make a node visit every parent of a block that
  thousands of files share, only for the answer to be no.
- **Removing a `public` claim needs no cleanup.** A unit only counts
  through claims that count (signed by a key that counts for some account
  here, and not retracted). Making something public again after a tomb takes
  a new claim, with a new `n`. When the set of authorized keys changes,
  every unit is built again.
- **A whole CID is public if its layout is**, according to a `unixfs`
  `same` claim (see [[#Same]]).
- A claim with an unknown mode is stored, but makes nothing public.

Public data is served over Bitswap (the IPFS block exchange protocol), and
data in `announce` mode is also announced; see [[#Amino]]. The
[[#Gateway]] serves public data over HTTP.

- **Every mesh member is told what's public**, whether or not it holds the
  data. A notice marks `public` claims as wanted by all members, so that any
  member can serve public data, fetching it first if necessary. A member
  knows that a block under a public root is public once it has whatever
  links to that block. So it learns this block by block as someone reads
  down the tree, or all at once from a CAR file.

```
hk public add [--serve] <cid>…   # anyone's to have; announced unless --serve
hk public add --tag <name>        # what a tag tags, as it does
hk public ls                      # mode and root of each
hk public check <cid>             # public or private, by whatever reaches it
hk public rm <cid>                # private again
```

## Amino

**Amino** is the public IPFS network. A node takes part in it when started
with `hk node run --amino [addr]` (or with `amino = true` in its
configuration).

### Connecting

- Amino is a separate network (swarm) from the mesh, and the node uses a
  separate key for it (`amino.key`), so nothing on Amino can be linked to
  the mesh. Unlike the mesh, it has no private network key. Peers on Amino
  can reach two things on the node and nothing else: its part of the
  Kademlia DHT (`/ipfs/kad/1.0.0`) and Bitswap 1.2.0.
- The node listens over TCP at the address you give (port 4015 by default),
  and over QUIC on the same port number over UDP, so a firewall should let
  both in. It dials other peers over either, because many peers list only a
  QUIC address.
- A peer behind a NAT (a router that blocks incoming connections) is often
  reachable only through a relay, a third node that forwards traffic
  (a `/p2p-circuit` address). `hk` first connects to the peer through the
  relay. From there it uses DCUtR, a hole-punching protocol, to establish a
  direct connection through the NAT, and closes the relayed connection once
  that succeeds. It does this because a relay cuts off the traffic it
  carries within minutes, and Kubo serves nothing over a relayed
  connection. Hole punching mostly succeeds only over QUIC; TCP seldom gets
  through a NAT.

### Being behind a NAT

The node finds out whether it's behind a NAT using AutoNAT, a protocol in
which peers try to dial back. If no peer dialling back reaches it:

- The node reserves a slot on two relays, chosen from among its peers that
  offer one. It listens through each relay and is reachable at those
  `/p2p-circuit` addresses, which is what its provider records say. Anyone
  who dials it there gets hole-punched through to a direct connection.
- A relayed address doesn't make the node suitable to serve the DHT, so
  while in this state it acts only as a DHT client.
- If a relay refuses or drops the node, the node leaves that relay alone for
  10 minutes and finds another.
- Once AutoNAT finds that the node can be reached directly, the node gives
  up its relay slots.

If publishing a provider record reaches no one in time (for example because
the closest peers can't be dialled), the node publishes it again at its
next check, a minute later.

### What's served

- A peer that asks for a block gets it if the block is public, or if the
  node fetched it from Amino to be shared. Everything the node fetches from
  Amino is shared unless it was fetched to be kept to oneself.
- Bitswap doesn't make a node hold anything for anyone else: a node
  receives only the blocks it asks for.
- Someone who wanted a block once may want it again, so what's fetched is
  served back to others. It's never *announced*, though, because indexers
  keep provider records long after the records have expired.
- Kubo only asks certain peers for blocks: peers that have sent it blocks
  before, peers on its local network, peers it's configured to stay
  connected to (`Peering.Peers`), and a few chosen at random. So a block
  that a node only serves, without announcing it, reaches a Kubo node only
  if that Kubo node is peered with this one or has had blocks from it
  before.
- **Blocks the mesh holds.** A block may be public but not stored on this
  node, for example because the node is over its capacity and let the block
  go. When a peer wants it, the node fetches it from the mesh's members and
  serves it once it arrives. If it hasn't arrived within 30 s, the node
  answers that it doesn't have it. A node knows a block is public as long as
  it has the block that links to it, and the linking blocks (the structure
  of a DAG, as opposed to the data in its leaves) are never trimmed. So a
  member that stores little can still serve everything the mesh has made
  public, keeping the most wanted blocks within its capacity. Only members
  of the main mesh are asked.

### Credit

**Credit** is what a peer is worth when it asks for a block, judged by how
much it has given this node compared with how much it has taken. It's
calculated as the mean of a Beta posterior (a running estimate that starts
from a prior assumption and is updated by evidence), counted in bytes:

```
(given + a) / (given + taken + a + b)
```

- *Given* is the blocks this node wanted from the peer and received.
- *Taken* is the blocks this node sent to the peer.
- A peer never seen before has the prior value, `a / (a + b)`. The prior
  expresses how cooperative the node is toward strangers (0.1), and it
  weighs as much as 1 MiB of evidence. So after a peer has given 1 MiB, its
  credit is halfway between the prior and what its behaviour shows.
- Both *given* and *taken* fade by a factor of `e` over the period `ttl` (a
  configuration setting), so a peer that goes quiet drifts back to the
  prior.
- Anyone can make new peer IDs at no cost, which is why the prior for a
  stranger is low.
- Credit is held only in memory. It starts from the prior again when the
  node restarts. Above 65,536 peers, the half heard from least recently are
  forgotten.
- Each time a leaf (a block holding data) is served to a peer, it counts in
  the leaf's `served` score, weighted by that peer's credit at the time it
  asked (see [[Replication as a Balance#Local value]]).

### What isn't served

A block that's private and a block that's missing get exactly the same
answer: the node says it doesn't have it, if the asking peer wants to be
told. The node answers only after a delay of 50 ms plus up to 50 ms more,
chosen at random, so the response time doesn't reveal which of the two it
is.

### Fetching from Amino

Fetching from Amino is for data that the mesh doesn't have.

**When it happens.** `hk dag fetch`, `hk cat`, `hk get` and
`hk dag export` ask Amino, through the running node, after the mesh members
turn out not to have the DAG. They only ask for a CID that nothing here
links to, or one that's public. The reason is that a private CID that
something here links to may belong to data that has been lost, and asking
Amino for it would reveal that it's wanted. `hk dag fetch --amino` asks
regardless.

**Finding sources.** The node looks in the DHT for providers of each root.
It also asks the peers it's already connected to whether they have some of
what's wanted. Its *sources* are the providers, plus any peer that says it
has part of the data or sends any of it.

**Requesting blocks.** The node asks only sources for blocks. It asks for
at most 256 at a time, and asks for each block from one source at a time, as
Kubo's fetch sessions do. Asking every connected peer for every block would
flood them, and Kubo only remembers a peer's first 1024 requests. Each
block received is checked against its CID and stored, and the blocks it
links to are then wanted too. If a source says it doesn't have a block, or
hasn't sent it within 3 s, the node asks the next source for it, because a
lost reply is never sent again.

**Giving up.** A fetch continues as long as blocks keep arriving, and gives
up after 20 s with nothing.

**Seeking more sources.** If a fetch has received nothing for 2 s, because
it has no source or none that holds much of the data, it looks for someone
who has one of the blocks it's waiting for. It picks a block it hasn't
looked for before, and repeats every 5 s while nothing arrives. It looks in
two places:

- the DHT; and
- a **router** (the setting `amino-routers`, using the Routing V1 HTTP
  API). A router knows many providers that the DHT doesn't, learned from the
  IPNI network's indexers.

The node searches for the blocks *under* the root, not the root itself,
because many peers may provide a DAG's root while holding little under it,
such as everyone who visited a website's front page.

Peers that a router finds are dialled and become sources. Those that serve
the DHT also join the node's routing table, so that the DHT finds more next
time. A router learns what it's asked about, just as a DNS server learns
which sites you visit. That's why it's asked only when a fetch stalls: the
more of Amino the node knows, the less often it needs to ask. The default
router is Kubo's, `delegated-ipfs.dev`, unless `amino-bootstrap` names the
peers of a separate Amino network. An empty setting means no router.

A fetch waits for a router's answer, and for the search for the roots'
providers to finish. However, a router that finds no one new doesn't stop
the fetch from giving up.

**Gateways.** Some providers that a router finds are *trustless gateways*,
which serve blocks over HTTP instead of Bitswap (addresses like
`/dns/…/tcp/443/https` or `…/tls/http`). Storage providers often work this
way. The node requests each block from them as `/ipfs/<cid>?format=raw`,
making up to 8 requests at a time to each gateway
(`amino-gateway-requests`). It checks each block against its CID, as with
blocks from Bitswap, and then wants the blocks it links to. A gateway that
sends something else, or answers 404, is treated as not having that block.
A gateway that has provided none of 16 blocks in a row is no longer asked.
A gateway sees what you ask it for, just as a Bitswap peer does.

**Keeping a fetch private.** With `--private`, what's fetched is kept to
oneself: other peers that ask for it are answered as if it were missing.

### Fetching through a member

A node in the main mesh that isn't itself on Amino can have another member
fetch for it. It asks the members that host its user, one at a time, using
the protocol `/holokeep/amino-fetch/1.0.0`. A member that is on Amino
fetches as it would for itself, sharing the data or keeping it private as
asked, and reports the outcome. The asking node then gets the data from the
mesh like anything else. A member that isn't on Amino says so, and the next
one is asked.

So the machines in a household needn't all be on Amino. One with open
ports, such as a relay, can be their way in, and what they want is shared
only among the user's own machines before reaching Amino.

### Announcing

The node publishes (provides) on the DHT whatever each `announce` claim
names: an anchor's current value, or the current members of a group such as a
tag, following Kubo's `roots` strategy. The node checks again within 5 s of
its catalog changing, and every minute regardless. It stops providing
anything that should no longer be provided, and the DHT library
republishes the rest. Nothing fetched is ever announced.

A provider record says where the node can be reached, so announcing
requires a public address, or the setting `amino-server`.

### Joining Amino

- The node joins through the peers its routing table held last time, kept
  in the repo's `amino-peers` file, which is written again each minute.
  It also uses Amino's standard bootstrap peers, or those `amino-bootstrap`
  names (an empty setting means none), but only while fewer than 20 peers
  were kept. Once the routing table holds 20 peers other than the bootstrap
  peers, it drops the bootstrap peers.
- **Why.** Every new node starts at the bootstrap peers, so someone who could
  pass as one could hand new nodes a routing table of their choosing (an
  *eclipse*). Four of Kubo's five bootstrap peers have RSA keys, and RSA and
  ECDSA (P-256) are the kinds of key that recent cryptography results are
  closest to. A peer whose ID is a hash of its key, which is what an RSA or
  ECDSA peer ID is, is routed through like any other while the node runs,
  but never kept in `amino-peers` to start from next time. RSA peers can't
  be refused outright: too many of Amino's peers still have RSA keys. An
  eclipse would reach only Amino, the public tier: fetches could fail, or
  someone could watch what's asked for, but the mesh needs its swarm key.
- AutoNAT determines where the node can be reached: the node asks peers to
  dial back to the address where they see it, and it only accepts an address
  that one of them actually reaches. With a confirmed address, the DHT treats
  the node as a server. Merely being seen at a port the node listens on isn't
  enough. The node also dials *out* from that port, and a firewall or NAT
  lets the replies back in while letting no one else in.
- `amino-server = true` makes the node a DHT server regardless, reachable at
  the addresses it listens on, as is appropriate on a local network.
- A peer that serves the DHT is added to the routing table at the addresses
  it says it listens on, wherever it actually connected from. So peers that
  dial in, and peers that a router finds, all add to the table. Only public
  addresses are accepted, from peers and from routers alike.
- **How many peers stay connected.** A Kubo node keeps its Bitswap stream
  to each peer open, so a connection to one that has ever asked for
  anything never goes idle. The node keeps at most a quarter of the files
  the process may open as connected peers (256 under the usual limit of
  1024; never fewer than 20). Past that, each second, it closes the
  connections of the peers heard from least lately. It keeps the peers a
  fetch is getting blocks from or dialling, and relays. While the process
  uses more than half the machine's memory, it refuses new connections.
  Before 0.8.13 nothing closed them, and miny, a DHT server on one core
  and 1 GB, ran out of open files or memory every 35 minutes or so.

### Checking on the node

`hk node amino` reports how the running node is doing on Amino:

- its peer ID, where it listens, and where it's believed to be reachable;
- whether it's a DHT server, and how many peers its routing table has;
- how many roots it provides, and how many peers it's connected to;
- how many times a router has been asked who has a block;
- how many peers it has reached through a relay, and how many it has
  hole-punched through to;
- whether it's behind a NAT, and if so, through how many relays it can be
  reached; and
- the last dial that failed, which explains why if the node can't join.

With `--peers`, it also lists each connected peer, its address and its
agent (software version, such as `kubo/0.42.0`).

## Gateway

`hk node run --gateway [addr]` (or `gateway = true` in the
[[Configuration]]) makes the node a **trustless gateway**, as the IPFS
specification defines it: it serves public data over HTTP to anything that
can't reach the mesh, such as a browser, `curl` or any IPFS client. The
gateway needs no trust, because a client checks each block it receives
against the block's CID.

- `GET` or `HEAD` on `/ipfs/<cid>?format=raw` (or with the header
  `Accept: application/vnd.ipld.raw`) returns the block. A whole file's CID,
  which names no block, returns the file, read through its layout.
- `?format=car` (or `Accept: application/vnd.ipld.car`) returns a `CARv1`
  archive of the DAG under the CID, depth first, with each block once. With
  `dag-scope=block`, it contains only that block.
- Only public data is served. Data that isn't here is fetched through the
  node, and only if it's public. A request for private data gets exactly the
  same answer as a request for missing data: `404`.
- Paths below a CID aren't served (`400`), and neither are other formats
  (`406`).
- The gateway speaks plain HTTP, on `127.0.0.1:4014` by default. Put a
  reverse proxy in front of it to provide HTTPS. Each connection has its own
  thread, with at most 32 at once, and idle connections are closed after
  15 s.

## Names

A device is identified by its key (its peer ID). Grants, lists of allowed
peers and certificates all refer to that key. A `name` claim gives the
device a label for people to read, shown by `hk node peers` and
`hk node status`. A name is never used to decide whether to let anything in.

- A device that has never been named names itself after its hostname when
  its node first runs. Since 0.12.9, the key its account signs with, if that's
  its own and not the machine's (see `hk device split`), is named
  `<login>@<hostname>` at the same time. After a key has been named, renamed
  or unnamed by someone, that choice stands.
- Any of a user's devices may name another one, which is useful when two
  machines have the same hostname. Naming a device again tombs (retracts)
  its previous name.
- The claim's targets are the device's key and its certificates. Every
  member holds the certificates, so the name reaches every member, in the
  same way that any claim reaches those who hold what it targets. Guests are
  sent only what's shared with them, so they never learn names.
- If several names count, the one with the greatest `n` wins, and among
  those, the one with the lowest CID. As a result, names given at the same
  time on two devices resolve the same way everywhere. Two devices may have
  the same name, so `peers` shows the name next to the peer ID, not instead
  of it.
- Listings at a terminal show names in place of peer IDs (since 0.12.9):
  `hk fs log` says who signed each version that way, and when a machine's key
  and its account's key signed together, it shows only `<login>@<machine>`.
  `hk device list` and `hk node grant ls` show the name beside the peer ID. A
  key with no name, one whose name another key has too, or one that's revoked
  is shown by the last 12 characters of its peer ID instead, so it can't pass
  for another. Piped output, or `--full`, has full peer IDs. Commands that
  give or take access still need the full peer ID.
- A name may be up to 64 characters, with no tabs or newlines, and no
  spaces at either end. Claims are stored, so a device's old names remain in
  its history even after they've been tombed.

```
hk node name                       # what this device is called
hk node name <name>                # call it this
hk node name --peer <id> <name>    # call another of the user's devices this
hk node name --rm [--peer <id>]    # call it nothing
```

## Backreferences

Every claim is also a **backreference** from its targets: answering "which
claims are about this block?" takes a single lookup. Claims are stored as
database rows (in the table `claims`, with targets in a shared
`claim_targets` table), so a tag is a row, not a file. The SQL view
`tags (target, tag, name)` lists simple tags.

Source: `src/claim.rs`, `src/store/claims.rs`; for Amino, `src/net/amino.rs` and `src/net/credit.rs`.
