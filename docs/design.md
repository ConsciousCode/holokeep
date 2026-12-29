# Design

Why holokeep is the way it is: what was chosen, what it was chosen over, and
what's still open. How each piece works is the [wiki](wiki/Data%20Soup.md)'s to
say, and each section links to its pages. The principles these follow from are in
the [README](../README.md#principles).

- [Identity](#identity)
- [Storage](#storage)
- [Codecs and importing](#codecs-and-importing)
- [Claims](#claims)
- [Anchors and the mount](#anchors-and-the-mount)
- [Who may say so](#who-may-say-so)
- [Retention](#retention)
- [Replication](#replication)
- [Meshes and sharing](#meshes-and-sharing)
- [Open questions](#open-questions)

## Identity

Wiki: [Blocks and CIDs](wiki/Blocks%20and%20CIDs.md).

- **A block is its multihash, not its CID.** A CID adds a version and a codec,
  which say how to read the bytes, not which bytes they are. So a link written as
  CIDv0 and one written as CIDv1 reach the same block, as in Kubo's blockstore.
- **Two hashes of the same bytes are two objects.** Treating them as one would
  mean knowing every hash of everything. Where it matters that they're equal, a
  `same` claim says so.
- **Ids are local; multihashes are what's exchanged.** A database gives each
  multihash a small number, which means nothing outside it. The first prototype
  assumed that every store was a local SQLite database that could be attached to
  the others, and that assumption is what broke it: a repo has to reach stores
  that are far away.

## Storage

Wiki: [Storage](wiki/Storage.md).

- **A file is a row, and its schema is its table.** This is Nayuki's "externalized
  relational database": a tag is kept as a row in a table of tags, not as a blob in
  a sharded directory with an index on top. It's a finer-grained take on Perkeep's
  blob servers. Specialized stores are only an optimization: one can be added or
  taken away, and the blocks moved between forms, without changing what any block
  is.
- **What a store can do is a set of small traits**, not one blob server interface: say what
  it has, give bytes, take them, or say what links to what. So a read-only archive, or an
  index with no blocks of its own, is a store too.
- **A store that keeps rows must give back the exact bytes**, or the CID breaks. So
  it only takes blocks in canonical form, and the rest fall through to a store of
  raw bytes. That's why the codecs report whether what they read was canonical,
  rather than refusing what wasn't.
- **Where a block lives is separate from how it's kept.** Volumes are places, and
  forms are ways of keeping. Most of what makes LVM complicated goes away, as
  blocks never change: moving one is copying it and updating a record.
- **Structure stays in the catalog; bulk goes to volumes.** Everything but file
  data is small, and it's what gets queried. Keeping it all in one database means
  the links to a block are known even while its bytes are on a drive that's
  unplugged.
- **Blocks are copied between volumes, never rows.** So two catalogs never have to
  agree on schemas, ids or versions.
- **A shared volume needs no log.** A catalog only has to notice what it wasn't
  told. Directories are compared by the writer's own timestamps, so clocks that
  disagree don't matter, and databases by a counter that a trigger stamps, so even
  a `DELETE` written by hand is noticed.
- **Offsets are known, never searched for.** The importer knows which range of a
  file each leaf came from, so it says so as it puts the leaf. Nothing scans files
  for blocks.
- **A file is stored once, as itself.** Its leaves are ranges of it, so it's read
  as one run of the disk, and a file imported where it is needn't be copied. The
  size at which a block leaves the database, 64 KiB, follows SQLite's own
  [measurements](https://sqlite.org/intern-v-extern-blob.html).
- **Indexes can be rebuilt, but not every table is an index.** Perkeep can throw
  its whole index away. Here the interned multihashes are primary data, while which
  store holds what is derived.
- **A transaction is as big as validity needs.** A leaf that nothing refers to yet
  can land on its own, so a big import needn't be all or nothing, or hold up
  everything beside it.

## Codecs and importing

Wiki: [Blocks and CIDs](wiki/Blocks%20and%20CIDs.md#codecs),
[Importing](wiki/Importing.md).

- **The codecs are our own**, mainly so that they can report canonical form, and for
  control over determinism. The ecosystem's are used in tests, to check ours
  against, and never at run time.
- **One small pair of traits for each codec** (`src/serde/`) keeps dag-cbor and
  dag-json to a few hundred lines each, and lets any `Serialize` type be encoded
  directly.
- **UnixFS is a reading of dag-pb**, an advanced data layout (ADL), rather than part of
  the codec, as go-unixfsnode has it. It was the first [view](wiki/Views.md), over a zip
  file's members, as it spans blocks, which is the hard part: a view of one file's bytes
  goes on top of it. A view asks for blocks and isn't told where they are, so that code
  from the soup could be given no more than that.
- **A view is asked for by name** (`report.docx@zip`), rather than chosen by what a file
  looks like, as a file may have several good readings and picking one says what the file
  *is*. What files look like only suggests views (`report.docx@/`).
- **A linked view is a symlink** (`/cid/<cid>@zip`), as a mount point is, so that it fits
  in a UnixFS directory, and it links to what it's of, so that keeping it keeps that.
  The view's name is each machine's own to look up, which is fine for views built in. One
  that's a program is named by its CID, so it can't change under a link.
- **Only what's common is built in**: zip, tar and gzip. Any other view is a
  [WASM program](wiki/Views.md) in the soup, so that a format few files are in costs
  nobody else code, nor lets its parser near the rest of `hk`. They're
  interpreted at first, as compiling would make small reads slower, while they're
  [compiled](../agents/memory/decisions/wasm-compiled-once.md) in the background, as
  they're loaded, for this time and the next.
- **Importing may be cut where a [chunker](wiki/Importing.md) says**, a WASM program too,
  as where a file's cut decides what it shares: a tar cut where its files are has their
  leaves. A chunker only says where, and `hk` cuts, so one that's wrong costs sharing,
  never a wrong file; and Kubo's layout stays the default, as it's what makes CIDs agree
  with `ipfs add`. [Why it came first](../agents/memory/decisions/chunkers-first.md).
- **What's in a file is said of it by an [extractor](wiki/Importing.md)**, a WASM
  program as well, as attributes under `hk.` and the program's own table
  (`hk.exif.taken`). They're worked out of the bytes, so any machine says the same, and
  the table keeps a program from saying what `hk` itself says. They're said of the
  file's contents, not its path, so a copy anywhere has them already.
- **A [job](wiki/Jobs.md) is a WASI program given only what it's named**: its inputs
  read only in `/in`, a `/out` of its own, no clock, network or randomness. So what it
  makes depends on the job alone, and is had again rather than run again, found by a
  `derive` from the job's block. WASI's calls are written in `hk`, over its own files,
  rather than taken from a WASI library, so nothing else is reachable, and both engines
  can run them; a job's compiled before it's run, being long enough to pay for it.
  [The user's reasons](../agents/memory/decisions/jobs-wasm-first-llm-as-host.md).
- **A model is asked through `hk.ask`, a call of `hk`'s, not a network**, and its
  first answer is kept: pure because it's kept, not because sampling was greedy, as
  temperature 0 still varies with how a server batches. An answer can't be worked out
  again, so it's an original, kept as an added file is, with what answered beside it
  rather than in the question, since no model's name pins its weights. A conversation
  is blocks each linking to the message before, so the question is one CID and what
  conversations share is kept once; a nonce asks again. Where a machine asks, and what
  model plays each role there, is in its own config, as two machines naming one URL
  needn't reach one server. Requests are Open Responses', the stateless part, sent as
  chat completions, which nearly everything speaks. Of two answers, the lowest CID's
  the one. [The user's say](../agents/memory/decisions/hk-ask-answers-are-kept.md).
  A machine with no model for the role asks through another of the user's
  machines, rather than the job moving: a job doesn't say ahead what it asks,
  handing it off would need every machine to agree that one can't, and its
  placement is already about what it reads. Roles aren't announced; asking finds
  out. [The user's say](../agents/memory/decisions/asks-are-forwarded-not-jobs.md).
- **What a job makes of a file is said of it as claims a machine makes**, attributes
  and tags, rather than as a new kind of block for summaries and memories: an
  attribute is already said of contents, found by `hk find`, and kept through
  edits, so a summary needs nothing more. A model's tags are mixed in with the
  user's, with `unreviewed` beside them till someone's looked them over, rather
  than kept apart; the job only ever takes back tags it gave, and none once the
  file's been looked over. A block of its own, for what's about several things or
  nothing in the soup (memories, journal entries), waits for memoria to write
  one. [The user's say](../agents/memory/decisions/job-tags-are-unreviewed-till-looked-over.md).
- **A pin is a keep that names machines**, rather than a kind of its own: the machine
  holds a copy whatever space costs, so it's never weighed by the balance there, while
  every other copy still is. A machine's capacity is its own to keep, so it, not the
  machine pinning, decides what fits, oldest pins first, and refuses the rest.
  [The user's say](../agents/memory/decisions/pins-are-keeps-on-machines.md).
- **A standing job is looked at, not told**: what it reads now makes a job, run unless it
  has been, so a change from the mount, another machine or `hk anchor set` is all had
  alike, with nothing to keep in step. [Why](../agents/memory/decisions/standing-jobs-are-open-terms.md).
  It stands in the soup as a file, so every machine knows it, and the one that runs it
  is worked out, not chosen: of those the file's pinned on, else of those holding it,
  the online one ranking first by rendezvous. Every holder of a block knows the others,
  so they agree; by the holders of its inputs, a machine would know only of those
  holding what it holds, and two could each think it theirs, or neither.
  [The user's say](../agents/memory/decisions/standing-jobs-stand-in-the-soup.md).
  Time and arriving files set one off the same way: the time's given, as `/in/time`,
  when the while it's in began, and each file of a folder is a job of its own, so a
  job stays a function of what it's given, and a file run on once is had after.
- **A program is stopped to be given bytes**, rather than asking for them itself. So it
  needn't know that blocks exist, and nothing of `hk`'s is lent to it.
- **A program lists all it has at once, by path**, and `hk` makes the tree, rather than
  being asked for one folder at a time. So names that lead out of an archive, or too many of
  them, are refused in one place, for views built in and not. A view of something too big to
  list, such as a database, would need another way.
- **A linked view isn't a link to other IPLD tools**: Kubo sees a symlink with text in it,
  and wouldn't keep what it's of. UnixFS has nowhere else to say it. It's one of the reasons
  for a UnixFSv2, but not enough of one yet to know what else that should hold.
- **Kubo's layout is the default**, so a file has the same CID here as in IPFS.
  Other layouts can be added, as they're strategy traits.
- **If there's a second layout, it should be content-defined**, not trickle. Trickle
  helps with appending and with streaming a file's start, and costs seeking. What
  hurts in practice is an insert: with fixed chunks, everything after it shifts, and
  no later leaf is shared with the version before. Choosing boundaries by a rolling
  hash of the content brings them back into line after the edit.
  - Kubo's `buzhash` does this under a balanced tree, so its CIDs could still be
    matched. Rabin's fingerprint costs several operations a byte against buzhash's
    or FastCDC's shift-and-add, for no better boundaries.
  - Interior nodes can be content-defined too, as in Dolt's prolly trees or bup's
    hashsplit, so an edit rewrites O(log n) nodes rather than the rest of a level.
    For big files that saves little, at about 46 KB of interior nodes per GiB. It
    would matter for trees of small leaves, such as a rope of lines or a big map.
  - Every layout of a kept file can share its bytes, so each costs only its
    interior nodes.

## Claims

Wiki: [Claims](wiki/Claims.md).

IPLD blocks only link one way. Holokeep indexes links backwards as well, so "what
refers to this?" is a question it can answer, and anything that changes can be said
by a block *about* another. This is the heart of Nayuki's tagging, and what could
take IPFS from a dead archive to a living local ecosystem.

- **Claims are tiny and very many**, often smaller than their own hashes. So one that
  fits in an identity CID is kept as rows and given no hash: its name is its
  content. That only works because the canonical encoder always gives the same
  bytes.
- **A claim is taken back whole.** A signed claim couldn't be edited anyway. So claims
  are made one relationship at a time, and one with many targets is only a batch.
- **Claims merge by union.** Targets are a set, and whoever says the same thing makes
  the same block.
- **A signature is a claim about claims**, not a field in them. So a keep said by two
  devices is one keep with two signatures, a batch takes one signature, and small
  claims stay small: 64 bytes inside each would rule that out.
- **`same` names the reading by which things are the same**, and never which is
  better. What's preferred depends on who's asking, and leaving it out is what lets
  claims join up. Likeness isn't transitive, so renditions of a work are a group.
- **A file's whole hash bridges layouts.** DASL and ATproto name a blob by it. A file
  asked for by that name can come from any layout, each block checked as it arrives
  and the whole at the end.
- **`lost` is a report, not a verdict.** Nobody can know that no copy exists, so it
  has a date, and ends when the block turns up.
- **What's derived may be the general case.** Tags, indexes and transcripts could all
  be seen as one graph of things made from others. `derive` is the first piece.

## Anchors and the mount

Wiki: [Anchors and Names](wiki/Anchors%20and%20Names.md), [Mount](wiki/Mount.md),
[Servers](wiki/Servers.md).

- **A name is bound to an anchor, not to what it is now.** So the root only changes
  when a name does, and each anchor has its own history. IPFS's MFS has to rehash up
  to one root at every change. Here an edit costs its own anchor's tree.
- **Names are petnames.** Anchors are global and secure, and names readable and one
  account's own, so two users' `wiki`s don't collide.
- **The root is a convenience.** An anchor is held until it's let go of, whatever names
  it, so nothing needs a place in a hierarchy to be safe.
- **Writing is an overlay.** Saves go to a work directory and are committed once
  they've been quiet a moment, so an editor's burst makes one version, and the result
  is what `hk add` would have made of the tree.
- **Paths on a machine never enter the soup.** A watched folder's path is known only to
  the machine that has it, so nothing comes to depend on it, and exporting can't leak
  it.
- **Forks are merged as they're read, never settled by a machine.** Every machine works
  the same merge out of the same claims, so two that notice a fork don't race to fix
  it.
- **What's found by what it's for is worked out, not filed.** A standing job's
  `jobs/<name>/` is made from its file, and `name@-tag/` from a tag, each time they're
  looked at, so nothing has to be kept in step with them, and moving or unmounting
  what they show loses nothing.
- **A filtered folder is carried by how it's reached.** Everything under a mount point
  already knows the name it was reached through, so `personal@-attic` puts what to
  leave out in that name. Then it's the anchor itself, written to like any path of it,
  and only looking up and listing need to know: no second kind of path for the rest of
  the mount to handle.
- **A link names what's there now, or names its anchor.** Only an anchor is the same
  thing as it changes, so a link to one is a mount point, and a second name for
  anything else (a file, a directory, what's under `cid/`) is a mark naming its block:
  nothing copied, and the names apart from then on. Either way round is said: to link
  a folder live (`hk fs ln --anchor`), it's made an anchor of its own first; to link
  an anchor as it is now, `--snapshot`. The flag names the
  anchor rather than "live", because making one gives the folder its own history and
  sharing, which the person should agree to knowingly.
- **An anchor can be a server.** Then its path is only where to find it, as with 9P.
  [Solaris doors](https://en.wikipedia.org/wiki/Doors_(computing)) are a good picture
  of it: a process attaches a door to a path, whoever opens the path calls straight
  into the process, and the open descriptor is a capability that can be handed on. (The
  door of `hk node run --door` is something else: where outsiders read what they hold
  a capability for.)

## Who may say so

Wiki: [Keys and Users](wiki/Keys%20and%20Users.md), [Grants](wiki/Grants.md).

- **A user is a key kept on no machine.** It's sealed with a passphrase, opened to let a
  device in or shut one out, and then forgotten. So a stolen device holds no more of
  it than anyone, which is what makes revoking mean something, and losing any one
  machine doesn't take the user with it.
- **Signatures are chained, so revoking cuts at a signature and not at a time.** A
  thief can write any date. They can't put something into the chain before its last
  honest signature. An honest key has one chain, so a fork shows that there's a copy
  of the key.
- **What isn't signed by someone authorized is kept, and says nothing.** It's what
  should happen to claims from a stranger's archive or another user's mesh.
- **What's another account's is answered as missing.** The bytes are shared and kept
  once, but knowing a CID isn't being able to read it.
- **Grants are a history, not a table.** Taking something away needs a place in the
  order of things, so that what a stolen device did at the same moment can be undone.
  A retraction has no such place. The model is SQL's grants, worked out alike by every
  machine, as `@localfirst/auth` does it. UCAN's tokens suit clients outside the
  mesh, where nobody has the whole history.

## Retention

Wiki: [Replication and Retention](wiki/Replication%20and%20Retention.md).

Blocks can't form loops, so counting references is enough to find everything that
nothing needs. Collecting is best thought of as clearing the *cache* of something that
never changes, not as deleting it from the universe. A block that's referred to but
isn't here may still be had from someone else.

- **Nothing goes for being old.** What's kept, and everything an anchor has been, stays
  until someone lets it go.
- **Not having heard of a reference isn't there being none.** So collecting asks every
  member first, waits a week, and is pardoned by any reference that turns up. A member
  that's away holds it up: slow is better than wrong.
- **Letting go is a slow trickle, always local.** Making copies and letting them go are
  the same balance with opposite signs, like soup convecting.
- **Deleting at once isn't built: a *purge*.** Leaked secrets, abuse material, or
  anything dangerous to hold shouldn't wait a week. The hard parts:
  - who may purge a block that several users refer to;
  - whether it reaches other machines, or only clears this one;
  - what's left behind so that it isn't fetched again, when a tombstone naming the
    hash itself points at the hazard;
  - finding every form of it, including whole files whose other leaves are wanted, and
    the records that say it was once here.

## Replication

Wiki: [Replication and Retention](wiki/Replication%20and%20Retention.md),
[Replication as a Balance](wiki/Replication%20as%20a%20Balance.md).

- **Safety is counted in what would have to fail**, not in copies. Two copies on one
  disk, or in one house, go together. Disks are found by serial number, as device
  numbers change between mounts and filesystem ids don't say that two share a disk.
  What can't be found, such as the house, can be said.
- **The number of copies is a balance, not a setting.** Another copy is worth less each
  time, and space costs more as a disk fills, so copies settle where the two meet, with
  no threshold to flap around. What's read here is worth keeping here too, so the same
  balance makes a cache.
- **A capacity is stated, never guessed.** Only its owner knows how much of a disk is
  meant for this.
- **Machines tell each other what's needed, not all they know.** Copying every
  machine's index to every other would cost them all, for nothing they use. Each
  exchange has its own reason: too few copies, something wanted, or a link to
  something held.
- **Machines agree without talking.** Each works out by the same hashing who should take
  a copy, and who should send it, so there's no stampede and nothing is sent twice.
- **What's known of other machines' copies is a belief**, kept apart from what's known
  of one's own. Before a copy is dropped, the others are asked again.
- **Auditing and trimming are one trickle**, whose pace answers to what it finds. The
  mesh murmurs rather than running in bursts.
- **Upkeep gives way to members by its own clock.** It runs on the loop that answers
  them, so each batch is as big as fits in about 100 ms, by how long blocks have taken:
  a slow disk gets smaller batches and a faster machine bigger ones, with nothing to
  tune. Giving upkeep a thread of its own would free the loop outright, but the catalog
  isn't made to be shared between threads, and timed batches were enough.
- **What's stored is counted, not looked up.** Database triggers keep each volume's
  bytes as blocks come and go, whichever process or build changes them, so weighing a
  trim doesn't sum every block, which took up to a second on a 400,000-block repo.
- **Asking members in turn suits a small mesh.** Provider records in a DHT, and gossip,
  are for one too big to be fully connected.
- **Distance could count for more.** Today, risks are shared or they aren't. Tags such
  as `{living-room, home, new-mexico}` could say how far apart two places are, and
  copies could be spread to be as far apart as possible, perhaps as Ceph's CRUSH does.

## Meshes and sharing

Wiki: [Mesh](wiki/Mesh.md), [Sharing](wiki/Sharing.md),
[Protected Meshes](wiki/Protected%20Meshes.md), [Capabilities](wiki/Capabilities.md).

- **Each tier is guarded one way.** Privacy needs either permission or encryption, and
  having both everywhere costs too much:
  - *Private* machines are trusted with plain data, and guarded by who's let in.
  - *Protected* machines, such as friends', hold only ciphertext. It's a commons, a way
    of looking after each other's data. Its accounting should be legible enough for
    trust, but not so financialized that it becomes a market.
  - *Public* data is guarded by neither, and what's private is answered as missing, in
    the same words and after the same time.
- **The trust boundary is the machine.** Users who trust the same machines can share one
  mesh, as a machine holds what it holds in the open.
- **Sharing an anchor is sharing a view of it**: "I'll take what you set on this as
  mine." It isn't a permission on the anchor everywhere, so others' views of it are
  their own.
- **A vault encrypts the same way every time, with its own secret.** So pushing again
  costs nothing and its own duplicates are kept once, while nobody can check whether it
  holds a file they know, as they could if the key came from the contents alone. The
  price is that two vaults share nothing.
- **Coming back after losing everything is social.** Friends hold the vault and the
  sealed root, so a friend's invitation and the passphrase bring it all back.
- **On the public network, a node has a key of its own**, so nothing there leads to the
  mesh. Only roots that someone chose to announce are announced, as the records outlive
  any change of mind.

## Open questions

**Privacy and trust**

- Duplicates show structure: that two people hold the same thing is useful to them, and
  a leak to anyone else. What people say about data is often more sensitive than the
  data.
- A threat model for each tier isn't written down.
- Spreading copies raises a legal question: whose drive is holding what?

**Claims**

- Keeping something on a *particular* machine. That may be better as a setting than as a
  claim, since it makes no sense to carry claims about where something should live.
- Live shared editing, with changes spreading as fast as they need to and settling into
  blocks afterwards. Curating a repo comes first by a long way.

**Storage**

- Recording each block's shape (a file's leaf, a HAMT shard, a claim), which its bytes
  always tell, to find what would be worth a specialized store without reading
  everything.

**Programs**

- Programs as pure functions over the soup: VLAD, in [RESEARCH.md](../RESEARCH.md), and
  the order that [views, importing and jobs](../agents/memory/decisions/wasm-compiled-once.md)
  would come in.
- Blocks that are views of others, so that a file opened up has a name of its own and
  keeps what it's of.
