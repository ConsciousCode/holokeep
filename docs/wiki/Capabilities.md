**Partly a design.** Two things exist today:

- snapshots (see [[#Snapshots]]); and
- sealed anchors. They can be published, kept current, held by friends, and read, from an
  archive file or from a holder's door, by anyone with the capability, including the anchors
  mounted inside them (see [[#Publishing, as it is now]], [[#Doors]] and [[#Mount points]]).

The rest of this page isn't implemented yet. It's the plan for
the last part of sharing across the trust boundary (see [[Sharing#Across the boundary]]),
written down so that it can be argued with before it's built.

## Overview

A **capability** is a short string that lets whoever holds it read an anchor, and possibly
write it, using encrypted data that anyone may store. (An *anchor* is a permanent identity
whose value changes; see [[Anchors and Names]].) No mesh member enforces a capability. Holding
the keys *is* the permission, and deciding what counts requires nothing but the anchor's own
key.

[[Grants]] remain the mechanism inside a [[Mesh|mesh]], where members enforce them on
unencrypted data, and [[Mesh#Visitors|visitors]] are the way for outsiders to get in through
such a member. Capabilities are for cases with no such member: a friend's protected mesh
holding the encrypted data, a CAR file (an archive of blocks), or a public gateway.

The scheme is a **cryptree**, following
[Cryptree](https://doi.org/10.1109/SRDS.2006.15) (Grolimund et al., 2006) and
[Peergos](https://book.peergos.org/security/cryptree.html): a key opens what's below it in a
tree, and nothing above it.

Peergos achieves the needed indirection with a map from random labels to blocks, one for each
writer, so that a parent refers to a child by label rather than by CID (the child's hash-based
name). Holokeep already has this kind of indirection in its
[[Anchors and Names#Mount points|mount points]], which refer to an anchor rather than to a
particular value. So Holokeep draws the boundary there: every anchor is encrypted ("sealed")
separately, and a parent refers to a sealed anchor together with its key. Within an anchor, the
sealed tree is an ordinary Merkle DAG (a graph of blocks linked by hash), with keys derived down
the tree.

Terms used on this page:

- **Sealing** means encrypting. *Plaintext* is the unencrypted form, and *ciphertext* the
  encrypted form.
- The **owner** is the account that publishes an anchor.
- A **holder** is any machine or file storing the ciphertext.
- A **head** is a current version of an anchor.

## Sealed anchors

A plaintext anchor is published as a **sealed anchor**. This is a new anchor, owned by a key of
its own, and the sealed value is set in that key's view of it. (A *view* is one key's version of
an anchor.)

```
owner seed   = derive(secret, "owner", anchor nonce)     an ed25519 seed: the key K
sealed nonce = derive(secret, "nonce", anchor nonce)[0..16]
sealed view  = identity CID of dag-cbor {"anchor": sealed nonce, "of": K}
```

Here the *anchor nonce* is the random bytes inside the plaintext anchor, and:

- `derive(k, label, data) = HMAC-SHA256(k, label || 0x00 || data)`, which is how
  [[Protected Meshes#Vaults|vaults]] derive keys.
- `secret` is derived from the account's vault secret, as
  `derive(vault secret, "capabilities", "")`. So it's preserved and recovered along with the
  vault secret (see [[Protected Meshes#Recovery from the passphrase]]).
- `K` is unrelated to the user's key and to the keys of all other sealed anchors. So a holder
  can't tell whose a sealed anchor is, or that two sealed anchors belong to the same person.

**`K` alone is the root of trust for the sealed view.** A set counts in the view if it was signed
by `K`, or by a key that `K` has given `/anchor/write` through
[[Grants#Grants on anchors|grants]] signed by `K`. These are judged like grants on anchors, with
`K` taking the owner's place. No mesh plays any part, so any machine that holds the claims can
determine which sets count. See [[#Judging a sealed view]].

`K` signs grants, as a user's key does, and little else. Each of the owner's machines that
publishes has its own **writer key**, derived from the secret, the anchor nonce and the machine's
device key, which `K` grants `/anchor/write` once. As a result, each writer's signatures form a
single chain, as [[Keys and Users#Signatures|sign chains]] require.

## Keys down the tree

Each sealed anchor has a random 32-byte **read key**. Every node of its tree has a **node key**,
derived from its parent's node key. The root's node key is derived from the read key:

```
root key             = derive(read key, "root", "")
child key, by name:  derive(k_parent, "name", entry name)
child key, by CID:   derive(k_parent, "cid", child plaintext CID bytes)
```

How a child's key is obtained depends on how it's linked:

- **A directory entry** derives its key from its name. An edit deep in the tree changes the CIDs
  along the path above it, but not their names. So every subtree beside that path keeps its keys
  and its ciphertext. Only the path is sealed again, just as only the path is rewritten in
  plaintext.
- **A link without a name** derives the key from the child's CID. This covers a file's chunks and
  the nodes between them, and anything linked to from a block that isn't a UnixFS directory. A
  file is therefore shared as a whole or not at all.
- **A sharded directory** (a HAMT, a large directory split across blocks) keys its internal
  shards by CID and its entries by name. Both are derived from the key of the directory itself,
  not of the shard. An entry's name is the name of its link minus the shard's index prefix (2 hex
  digits at fanout 256). So an entry keeps its key, and its ciphertext, however the HAMT's shards
  are rearranged around it.
- **An identity CID** (which contains its own data) isn't sealed, since its content is already in
  the parent. It appears unchanged in `links` (described below).
- **A mount point** doesn't derive its key. The key is stored in the parent's sealed node (see
  [[#Mount points]]).
- **An entry kept from an earlier read key** doesn't derive its key either. The key is stored in
  the parent's sealed node (see [[#Revoking]]).

A block is sealed under its node key in the same way as a vault block, with the same layout (see
[[Protected Meshes#Encrypted block format]]), using the node key in place of the vault secret:

| Label | Use |
|---|---|
| `"key"`, plaintext CID | the XChaCha20-Poly1305 encryption key |
| `"nonce"`, plaintext CID | the first 24 bytes are the nonce |
| `"bat"`, plaintext CID | the block access token (see [[#Reading]]) |

Sealing is **deterministic**: the same plaintext in the same place under the same read key always
produces the same ciphertext, on any machine. This is what allows machines that never coordinate,
and forks that are merged later, to arrive at the same sealed blocks (see [[#Writing]]).

No key commitment is needed in addition to the authenticated encryption (AEAD). A reader always
learns from the parent which plaintext CID to expect before deriving a block's key, and checks
the plaintext against it.

## Sealed nodes

The encrypted content of each sealed block is a dag-cbor map, which is padded:

| Key | Type | Meaning |
|---|---|---|
| `block` | bytes | The whole plaintext block. Its CID is checked when unsealing. |
| `links` | `[Link]` | The ciphertext CID for each of the block's links, in the order the block lists them. |
| `keys` | `{string: bytes}` | Node keys for entries that don't derive theirs, because they're kept from an earlier read key (omitted if there are none). |
| `mounts` | `{string: Mount}` | The sealed anchor named by each mount point among the entries (omitted if there are none). |

`links` is stored because it can't be computed from `block`. A child's ciphertext CID is the hash
of its sealed bytes. Computing that requires the child's plaintext, which a reader only has after
fetching the child by that very CID. Storing the links keeps the sealed tree an ordinary Merkle
DAG, which holders can check, keep, collect and serve like any other blocks, without an index of
labels like the one Peergos needs.

A file's chunks are sealed nodes too, containing only `block`. The plaintext block is unchanged
UnixFS (or whatever it was). So unsealing yields exactly the plaintext DAG, CID for CID: sealing is
a transformation of the plaintext, not a data format of its own.

### Padding

The encoded map is followed by zero bytes up to the next size class:

```
size classes: 256 B, 512 B, 1 KiB, 2 KiB, 4 KiB, then each multiple of 4 KiB
```

No length is stored. A dag-cbor value marks its own end, so unsealing decodes one item and requires
everything after it to be zero. Each plaintext therefore has exactly one padded form. Padding is
part of the format, because it changes each ciphertext's size and therefore its CID. The size class
depends only on the length, so it's the same on every machine.

## Mount points

Implemented, except for revoking. A plaintext mount point is a symlink to `/anchors/<anchor>`,
and it's sealed like any block. The parent's `mounts` table says, for that entry, which sealed
anchor it is and how to read it:

| Key | Type | Meaning |
|---|---|---|
| `view` | Link | The sealed view of the mounted anchor. |
| `read` | bytes | Its current read key. |

In a HAMT, a mount point is listed in the `mounts` of the shard that holds its entry, under the
entry's name without the index prefix. Entries whose names aren't valid UTF-8 aren't sealed as
mount points.

- **Sealing.** Publishing seals each mount point as the sealed anchor that its target is published
  as, `Published::of(secret, anchor)`, so its view and read key are derived like those of any
  published anchor. An entry is only examined if its link's `Tsize` (declared size) is at most 256
  bytes or unspecified, and it's dag-pb. It qualifies if it's a symlink whose target is
  `/anchors/` followed by an anchor's CID (not a view's). A snapshot (`hk cap export`) seals mount
  points as the symlinks they are, without `mounts`.
- **Publishing.** Publishing an anchor also publishes each anchor named by a mount point in
  whatever is newly sealed, and so on down, each once, even if there are loops. An anchor that has
  no value yet isn't published. Each is published separately, with its own manifest and capability,
  is listed by `hk cap ls`, and is kept current by the node like any other. Only newly sealed
  content is examined. So a mount point in a directory that hasn't changed since the last head
  isn't published again when what mounts it is published; it was published when it was first
  sealed. Unpublishing a mounted anchor leaves whatever mounts it still referring to it, and its
  readers read its last head for as long as that's held.
- **Reading.** A reader of the parent also reads each mounted anchor, from the same CAR or door, at
  that anchor's own latest head. It reads each sealed view once, and remembers each head it read
  (see [[#Remembered heads]]). If a mounted anchor can't be read, or is out of date, the reader
  reports it and reads the rest. Only the anchor named by the capability must be readable.
  `hk cap import` prints `mount <path>\t<plaintext root>` for each mounted anchor read, where the
  path, separated by `/`, is relative to the root of the capability's anchor. A capability for a
  mounted anchor reads that anchor and nothing above it.

**Sharing a folder turns it into an anchor.** If you run `hk cap publish <path>` on a folder that's
neither an anchor nor a mount point, it's first turned into one, as by `hk fs anchor` (see
[[Mount#From outside: `hk fs`]]). The folder's content becomes the value of a new anchor, and the
folder becomes a mount point to it, in one set of the anchor that contained the folder. The change
is visible in the owner's tree, but the [[Mount|mount]] shows a mount point as the directory it
used to be.

A reader learns the plaintext anchor that a mount point names, since it's the symlink's target,
but not whose it is.

Revoking the readers of a mounted anchor changes its read key. That changes the parent's `mounts`
entry, so the path from the parent to its root is sealed again, and nothing else. This is part of
revoking (phase 5).

## Heads

At any moment, a sealed anchor's value is given by a set in the sealed view, made by a writer. The
set's value is a sealed **head block**, in the vault block layout, with keys determined by the
plaintext set that it carries:

```
head key   = derive(read key, "head", inner set CID bytes)
head nonce = derive(read key, "head nonce", inner set CID bytes)[0..24]
```

(What's implemented derives the head key differently; see
[[#How it differs from the rest of this page, for now]].)

| Key | Type | Meaning |
|---|---|---|
| `root` | Link | The ciphertext of the anchor's value. |
| `set` | bytes | The plaintext set of the anchor for the owner's view, with that value, its `wrote` and `prev`. This is called the *inner set*. |
| `sign` | bytes | The writer's signature of that set. |
| `past` | bytes | The previous read key, so that a reader with the current key can read the anchor's history (omitted for the first key). |

- The sealed set (the outer one, in the sealed view) has no `wrote`, because that would reveal
  names. The inner set has it.
- The head block is padded like a sealed node.
- A machine of the owner's that can unseal a head counts the inner set in the owner's plaintext
  view, as a set made by the writer, whom the owner has allowed to write as a
  [[Mesh#Visitors|visitor]]. So what's written using a write capability reaches the plaintext.
- A machine hosting the owner keeps each sealed anchor current. When the plaintext anchor's value
  changes, the machine seals the path to each change, makes a head, and pushes the ciphertext, with
  a manifest (a list of what was published), to wherever the anchor is published, in the way a vault
  pushes (see [[Protected Meshes#Manifests]]). Manifests are incremental: each lists what's new and
  links to the previous one with `next`.

## Capability strings

A capability is a dag-cbor value encoded as multibase base32 text, like a ticket (see
[[Mesh#Joining]]), starting with `hkcap`. Its fields are:

| Key      | Type          | Meaning                                                                                                                                 |
| -------- | ------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| `view`   | Link          | The sealed view, which names `K`. Omitted for a snapshot.                                                                               |
| `root`   | Link          | A fixed sealed root: a snapshot, which has no heads. Omitted otherwise.                                                                 |
| `plain`  | Link          | A snapshot's plaintext root, used to derive the key and nonce of its root block. Omitted otherwise, since a head states it.             |
| `read`   | bytes         | The read key.                                                                                                                           |
| `write`  | bytes         | An ed25519 seed (private key material) to which `K` has given `/anchor/write`, for a capability that can write (omitted for read-only). |
| `of`     | Link          | The plaintext anchor that the writer's plaintext sets belong to (only with `write`).                                                    |
| `for`    | Link          | The user whose view of the plaintext anchor those sets are for, namely its owner (only with `write`; omitted if the owner's repo has no user). |
| `reader` | bytes         | An X25519 seed (a key-exchange key), to whose public key the keyring encrypts the read key. Used in a reader's capability in place of `read` (see [[#Keyrings]]). |
| `at`     | `[Multiaddr]` | Network addresses where some holders of the ciphertext listen (omitted if they're found some other way).                                |

Each write capability has its own writer key, so each has its own signature chain, and removing one
capability's write access leaves the others'. A write capability reveals the plaintext anchor and
the owner's user key to its holder; a read capability doesn't.

## Snapshots

Implemented. A **snapshot** is a DAG sealed under a fresh random read key, with no heads, so it
never changes. Its capability contains `root`, `plain` and `read`.

- `hk cap export <cid> <car>` seals the DAG, first fetching through the node whatever isn't here,
  writes the sealed blocks to a CARv1 archive whose root is the sealed root, and prints the
  capability.
- `hk cap import <capability> <car>` unseals every block from the CAR, checking each against its
  plaintext CID and checking each sealed node's padding, puts the blocks in the repo, and prints the
  plaintext root.

A snapshot can also be read from a door (`--from`), like any sealed blocks (see [[#Doors]]). It
seals no `mounts` (see [[#Mount points]]), and `keys` are followed when reading but never written,
until revoking starts creating them.

A test vector: take the file `hello, sealed world` (a raw leaf) in a directory under the name
`hello.txt`, with directory CID
`bafybeig3b3oi7lruke4xl5rd6b5qsi6bmug2x6ltoqhf276doiiirzvcq4`. Sealed under a read key consisting
of 32 bytes of `0x42`, it becomes two blocks: the file's,
`bafkreic2niwyy4jblogxyxnaov4iyrw625y7r6ai6zv3bhlsh2wovsrpxe`, and the directory's, which is the
sealed root, `bafkreifhyh75rbh3ekfa64angthj2xfmlkd7yesd2vepbtbcemxrac5scy`.

## Publishing, as it is now

Implemented, as the first parts of phase 2 (see [[#Phases]]):

- `hk cap publish <anchor> [-o <car>]` accepts an anchor, or a path in the soup that is an anchor or
  a mount point of one (see `hk fs` on [[Mount]]). It seals whatever has changed in the anchor since
  it was last published, makes a head block, and sets the sealed anchor to it, signed by `K`. With
  `-o`, it writes everything published for the anchor, including every head, to a CARv1 whose root is
  the latest set. It prints the capability, `{read, view}`, which is the same every time.
- `hk cap unpublish <anchor>` stops publishing. The vault lets go of what was published, which is
  eventually collected everywhere it's held. Until then, anyone with the capability can read the last
  head.
- `hk cap ls` lists the published anchors, each with its capability.
- `hk cap import <capability> [<car>]` reads the latest head of a sealed anchor, from the contents of
  a CAR or from a holder's door (given with `--from`, or the doors named in the capability), unseals
  its tree into the repo, and prints the plaintext root. `hk cap publish --at <multiaddr>` names
  doors in the capability that it prints.
- The running node republishes each published anchor every 10 s, if its value has changed.

### Sealing what's changed

To seal an anchor again, the publisher walks the new tree alongside the tree of the last head, which
the owner can open. Wherever a block's plaintext CID and key are the same as before, the ciphertext is
the same, so the block isn't read or sealed again. Where a directory has changed, its previous version
is opened to find, by entry name (or by a HAMT shard's index), which things below are unchanged. So
only the paths leading to changes are sealed, just as only those paths are rewritten in plaintext.

### Manifests

What's published belongs to the vault's account, like what the vault protects (see
[[Protected Meshes#Vaults]]). Each publication stores a **manifest**, a dag-cbor map, which the vault
keeps in place of the previous one:

| Key | Type | Meaning |
|---|---|---|
| `manifest` | string | `"holokeep-cap-1"` |
| `view` | Link | The sealed view that it belongs to. |
| `blocks` | `[Link]` | What this publication created: the sealed blocks that are new since the last one, the head block, the set and its signature. |
| `parts` | `[Link]` | Further manifests listing the rest, beyond 1024 entries (omitted if there are none). |
| `next` | Link | The previous manifest (omitted for the first). |
| `sealed` | bytes | Which plaintext anchor it belongs to: `{anchor}` in dag-cbor, sealed under `derive(secret, "manifest", "")` in the way a head block is. |

Every link is unencrypted, so whatever holds the vault keeps everything, every head included, through a
single keep, without having to read any content. To find which anchors to republish, the node reads the
vault's keeps and unseals `sealed`, so no unencrypted record about them is kept.

As a result, a friend's protected mesh that holds the vault (see
[[Protected Meshes#Holding for a friend]]) holds what's published just as it holds anything the vault
keeps. The node of the user's protected mesh, acting for the vault, copies it there, and the friend's
node keeps it under the vault's keep. What a holder has is enough to read from: the sets of the sealed
anchor and their signatures, found by what links to the sealed anchor, and everything else by CID. Only
the user's own node publishes; the node of a protected mesh, acting for the vault, doesn't.

### How it differs from the rest of this page, for now

**The read key is derived.** The read key has numbered versions, called **epochs**. For the first,
epoch 0, it's `derive(secret, "read", anchor nonce)`. For each later one, it's
`derive(secret, "read", anchor nonce || epoch as 4 big-endian bytes)` (see
[[#New read keys, as it is now]]).

**Writer keys.** Each of the owner's machines writes with its own writer key: an ed25519 key from the
seed `derive(secret, "writer", anchor nonce || device key CID bytes)`, where the device key is the one
the catalog signs with (empty if there is none). Before the machine's first head, `K` gives the writer
key `/anchor/write` on the sealed anchor (see [[#Writers' grants]]). A head's set lists in `prev` every
existing head of the sealed view. If the value being published is already that of the single latest
head, no new set is made.

**Head blocks.** A head block is padded and sealed using only `derive(read key, "head", "")`, called the
head key. Its layout is:

- the 43-byte header, with the block access token `derive(head key, "bat", "")`. This token is the same
  for every head, so a reader can prove that it knows it before it has any head;
- then a 24-byte nonce, `derive(head key, "nonce", padded)[0..24]`;
- then the XChaCha20-Poly1305 ciphertext under the key `derive(head key, "key", "")`, with the header as
  associated data.

So the same head always seals the same way. The head block is a dag-cbor map:

| Key | Type | Meaning |
|---|---|---|
| `plain` | Link | The plaintext root, used to derive the root block's key and nonce. |
| `root` | Link | The sealed root. |
| `sets` | `[Link]` | The CIDs of the plaintext anchor's sets that this head reflects, sorted: the anchor's heads where it was published (omitted if there are none). |
| `set`, `sign` | bytes | For a head made by a capability's writer, the plaintext set it carries, and that set's signature. |
| `past` | bytes | The read key preceding the one this head is sealed with, for heads made after the read key changed (omitted in the first epoch). |

**Judging heads.** A reader judges the sealed view by its own rules, not through the catalog's views,
because a repo without users would let anything count there. A set of the sealed anchor is a head if:

- it's for no other view;
- it's signed by `K`, or by a key that `K` allowed to write and hasn't removed that permission from (see
  [[#Writers' grants]]); and
- no other such set lists it in `prev`.

The reader reads the latest head, ordering by `at` and then by CID.

**Remembering.** A reader remembers the last head it read of each sealed view (see
[[#Remembered heads]]), so it notices if a holder offers an older head as the latest. It reads from one
door at a time, and tries the next if one fails or is out of date.

### Writing, as it is now

- `hk cap grant <anchor>` creates a writer for a published anchor: a fresh random ed25519 seed, to which
  `K` gives `/anchor/write` on the sealed anchor. The grant is kept in a new manifest that the vault keeps
  in place of the previous one. If the mesh has grants, the owner also gives the writer key
  `/anchor/write` on the plaintext anchor, as a visitor (see [[Mesh#Visitors]]), so that what it writes
  can count in the owner's view. The command prints the write capability.
- `hk cap write <capability> <root>` reads the latest head, from CAR files or from a holder's door, as
  `hk cap import` does. It then writes `root`, a tree in the writer's repo, as the version after it:
  - The whole tree is sealed. Since sealing is deterministic, unchanged parts seal to what they were.
    Each mount point that was read is sealed as before, using the plaintext anchor that its symlink names.
    One that wasn't read stays a symlink.
  - The head block carries the plaintext **inner set**. It's a set of the plaintext anchor with the value
    `root`, for the view of the capability's owner. It comes after the plaintext sets that the head being
    read reflected (its `sets`, and its inner set if a writer made it), and it's signed by the writer key.
    Neither the inner set nor its signature is stored in the writer's catalog next to the signature that's on
    the writer's chain.
  - The head's set in the sealed view comes after the head that was read, and is signed by the writer key.
  - The sealed blocks, head block, set and signature are sent to the first door (given with `--from`, or
    named in the capability) that accepts them (see [[#Doors]]), or, with `-o <car>`, written to a CAR.
- **Taking in.** The owner's node, as it keeps published anchors current, takes in writers' heads. So does
  `hk cap take <car>...`, which first puts a writer's CARs into the repo. They take in each set that counts
  in a sealed view published by the vault, whose head carries an inner set that isn't here yet:
  - The inner set must belong to the plaintext anchor that the sealed view is published from, have as its
    value the head's `plain`, and have a signature that verifies. It counts as already here if the catalog
    has a signature of it by its signer.
  - Its tree is unsealed into the repo, as the owner's account, together with the inner set and its
    signature.
  - The inner set counts in the owner's view if the mesh's grants let its writer write the plaintext anchor,
    as a visitor. If they don't (for example when there are no grants), the owner's machine sets the anchor
    to that value itself, after the inner set and whatever that came after. `K`'s grants, which are the
    owner's, are what allow the writer to write. Either way, the history keeps the writer's set and
    signature.
  - If this creates a fork, it merges as any fork does, and the anchor is published again. Publishing seals
    on top of the latest head made by the owner's machines, not by a writer. So what the writer wrote, which
    seals again to the same blocks, goes into the vault's manifest. The anchor is also published again when
    the plaintext sets that the latest head says it reflects aren't the anchor's current heads, even if the
    value is the same.
- `hk cap import` and `hk cap write` can read several CARs as if they were one, which a reader needs when it
  has the published data plus a writer's CAR.

### New read keys, as it is now

- `hk cap rekey <anchor>` moves a published anchor to its next epoch. Its current value is published again,
  sealed under the new epoch's read key. The vault's manifest records the epoch as `epoch`, in the sealed map
  next to `anchor` (omitted for 0). The command prints a capability with the new key. Anyone who should keep
  reading needs it, and writers need new write capabilities (`hk cap grant`). Their existing write grants
  remain in force.
- **Sealing across keys.** Publishing seals on top of the latest head made by the owner's machines, under the
  key that head was sealed with. For an entry that hasn't changed since then, and whose key would be different
  under the new read key, the ciphertext is kept. Its parent's sealed node records its node key in `keys`,
  under its name, and nothing below it is sealed again. So a new read key only causes the root to be sealed
  again, and later the paths to whatever changes. A kept entry stays kept, with its key carried forward, until
  it changes. A file's chunks, a HAMT's shards, and anything else without a name are sealed again under the new
  key when the thing containing them changes.
- **Reading back.** Each head after the first epoch records the previous key in `past`. A reader that merges
  heads (see [[#Writing]]) opens each one with its capability's key, or with a key obtained from the `past` of a
  later head, and unseals each tree with the key that opened its head. The owner's machines open heads using
  the keys of every epoch, which they derive.
- **The old key.** A capability with an old key can still present the token for old heads at a door, so it's
  still told about heads, but it can't open any head sealed since the change; `hk cap import` reports that its
  key has been changed. Whatever the holder read before, and whatever has been kept unchanged since, it can
  still unseal from blocks that it obtains. Revoking makes a key useless for new content, not for content its
  holder already had.
- **Anchors that mount it.** A new read key changes the `mounts` entry of every mount point of the anchor. So
  `rekey` then searches each other anchor that the vault publishes for mount points of it. It walks only
  directories and HAMT shards, never going further into a file than its root. Each anchor containing such a
  mount point is published again: the directories and shards leading to the mount point are sealed again even
  though they haven't changed, so that their `mounts` carry the new key, and nothing else is sealed again.
- Readers who have a reader's capability continue reading across key changes (see [[#Keyrings]]). Those who were
  given a read key need a new capability.
- **Resealing and forgetting.** `hk cap reseal <anchor>` seals the whole tree again under the current read key,
  keeping nothing that was sealed under an old key, and publishes it. With `--forget`, the vault then keeps a
  single manifest for the anchor, with no predecessor. It lists every block of the head just made, every grant
  on the sealed anchor with its signature, and the latest keyring with its signature. The vault lets go of all
  earlier manifests. So the old ciphertext and the earlier heads are eventually collected wherever only the vault
  was keeping them. Writers and readers carry on, but the anchor's past can no longer be read back from the
  vault. Readers who kept blocks still have them.

### Keyrings

A **reader's capability** is `{view, reader, at?}`. It contains no read key, only the seed of an X25519 reader
key. The read key of each epoch is published in the sealed view's **keyring**, encrypted ("boxed") to each
reader's public key. A keyring has these fields:

| Key | Type | Meaning |
|---|---|---|
| `keyring` | string | `"holokeep-keyring-1"`. |
| `view` | Link | The sealed view. |
| `epoch` | uint | The epoch whose read key is boxed. |
| `boxes` | `[bytes]` | A sealed box containing the read key for each reader, plus boxes of random bytes, bringing the number to a power of two, and at least four, all sorted. |
| `prev` | Link | The keyring that this one replaces (omitted for the first). |

- A **box** is 80 bytes: an ephemeral (single-use) X25519 public key, followed by the read key encrypted with
  XChaCha20-Poly1305 using an all-zero nonce, under the key
  `derive(shared secret, "box", ephemeral public || reader public)`, which is unique to the ephemeral key. Anyone
  can see how many boxes there are, so roughly how many readers there are, and when the keyring changes, but not
  whom any box belongs to.
- `K` signs every keyring. The latest one is chosen by highest epoch, then by being named by no other as `prev`,
  then by latest signature. So two keyrings made within the same second are still ordered.
- A reader opens the latest keyring signed by `K` and tries each box. With the read key obtained, it reads as with
  any capability. It stores nothing of its own besides the seed, so it keeps reading across every new key that's
  boxed to it. `hk cap import` does this from CARs, or by asking a door `{Keyring: {view}}`. A door answers anyone
  with the latest keyring it holds and its signature. The door finds it by following `K`'s chain of signatures,
  because a hashed block's link to the view (an identity CID) isn't indexed.
- `hk cap reader <anchor>` creates a reader: it makes a fresh seed, adds its public key to the list of readers in
  the vault's manifest (`readers`, next to `anchor` and `epoch`), and stores in a manifest a new keyring with a box
  for it. `hk cap readers <anchor>` lists the readers by public key in base32. `hk cap unread <anchor> <reader>`
  removes one. It starts a new epoch, as `hk cap rekey` does, whose keyring boxes the new key to every reader
  except the removed one. A capability containing a read key directly, instead of a reader key, is cut off by this
  just as by any key change.

### Taking write away, as it is now

- `hk cap writers <anchor>` lists, by peer ID, each key that `K` has given write access on the sealed anchor:
  whether it can still write, or, if not, how many of its sets still stand, and which one is this machine's own
  writer key.
- `hk cap revoke <anchor> <writer>` makes `K` sign a grant removing `/anchor/write` on the sealed anchor from the
  writer, after all existing grants there. Its `stands` field lists the writer's latest sets there: those that no
  other set of the writer's names as `prev`. The grant goes into a new manifest kept by the vault. If the mesh has
  grants and the writer may write the plaintext anchor as a visitor, that permission is removed too, with its latest
  sets in the owner's view left standing.
- Wherever the grant has arrived, readers, doors and the owner's machines treat the writer's later sets as not
  counting: a door rejects its writes, and the owner's node doesn't take them in. Revoking the writer key of one of
  the owner's own machines only lasts until that machine publishes again, at which point `K` gives it write access
  anew.
- Publishing records in its manifest every head that it names as `prev`, with their signatures and head blocks. So
  what a writer wrote is kept by the vault once it's been taken in, and holders of the vault hold the heads that the
  latest one replaces.

### Writers' grants

A sealed view's grants are judged like a mesh's grants (see [[Grants]]), but independently: it's as if `K` founded a
mesh containing only itself, with every other key a visitor of it, holding whatever `K`'s grants on the sealed anchor
give.

- The first grant is `{target: [K], add: ["/"], prev: []}`. It has the same form for every `K`, so a reader can
  construct it itself. It's stored, with `K`'s signature, but doesn't need to be sent. A writer's grant gives
  `/anchor/write` on the sealed anchor, comes after the earlier grants, and is signed by `K`.
- A set counts if it's signed by `K`, or by a key that held `/anchor/write` at the time, or if it's among, or comes
  before, the sets that a grant removing a writer's access lists as standing.
- A head's grants travel with it: in the manifest, and in a door's answer about heads, as claims about the sealed
  anchor. A catalog finds grants by the anchor they're on, not by following references, because a hashed block's link
  to an identity CID isn't indexed.
- From the point of view of a mesh's own grants, grants that follow a different first grant, as a sealed view's do,
  are a separate history; they aren't treated as waiting for anything in the mesh's.
- A head that was read before is assumed to still count as it did then, whatever grants are offered with it now (see
  [[#Remembered heads]]).

### Remembered heads

`hk cap import` records the head that it read of a sealed view in the reader's repo, in the file
`heads/<uid>/<sealed view>`. The file is a dag-cbor list of two byte strings: the set, and `K`'s signature covering
it. It's written to a temporary file and renamed into place, only after everything read is in the repo. The record is
private to the reader: neither shared nor signed.

On the next read, the remembered head is judged along with the offered heads, as one more candidate. A newer head names
it as `prev`, or is later, and so replaces it. If the remembered head is still the latest and wasn't among those
offered, then what's offered is out of date, whether stale or deliberately withheld. The read then fails with the message
"its latest head is older than one read before", and the next door is tried. A reader with nothing remembered reads
whatever is latest among what's offered.

## Doors

Implemented. A holder may open a **door**, an entry point for outsiders (`hk node run --door [<addr>]`, port 4013 by
default). A door is a separate libp2p network (swarm), apart from the mesh's. It uses TCP with noise and yamux (for
authentication and multiplexing), without the private network key, under the node's key. It lets anyone in, but only to
make requests on the protocol `/holokeep/cap/1.0.0` and nothing else. Whoever is let in there never reaches the mesh's
network. The door reads the repo through its own catalog on its own thread, so it can answer for anything the repo holds,
including a friend's vault.

The name "door" only means that it's where outsiders come in. It isn't a Solaris door (a mechanism for calling into a
server through a path), which `docs/design.md` suggests as a way of thinking about servers mounted on anchors.

Requests are encoded as CBOR (via serde):

| Request | Answer |
|---|---|
| `{Heads: {view: CID bytes, at: uint, proof: bytes}}` | The sets of the sealed view's anchor, their signatures, and the head blocks they set it to. |
| `{Blocks: {wanted: [[CID bytes, proof]], at: uint}}` | Each block whose proof is valid, up to about 4 MiB; the rest are requested again. |
| `{Write: {view: CID bytes, set: bytes, sign: bytes, blocks: [[CID bytes, data]], last: bool}}` | `[[view, empty]]` if it's accepted; nothing if not. |
| `{Keyring: {view: CID bytes}}` | The latest keyring held for the view, and `K`'s signature of it, given to anyone (see [[#Keyrings]]). |

The answer has the form `{blocks: [[CID bytes, data]]}`, with nothing for anything that isn't proved or held. A **proof**
is a block access token proof, as described in [[Protected Meshes#Block access tokens]]. It's computed over the requested
CID (the sealed view, in the case of heads), the asker's peer ID, and the time `at`, which must be within 300 s of the
door's clock.

- **Heads** are given to whoever proves knowledge of the heads' token, `derive(head key, "bat", "")`, which is checked
  against the token inside a head block that the door holds. So heads are only given to someone who has the read key.
- **Blocks** are given to whoever proves knowledge of each block's token, which is checked against the token that the block
  carries. A reader derives a sealed node's token, `derive(node key, "bat", plaintext CID)`, as it unseals the node's
  parent, and requests all the blocks of one level at once, 64 per request. A plaintext block carries no token, so it's
  never handed out.

A reader checks every block it receives against its CID, and judges the heads as it would heads from any other source (see
[[#Publishing, as it is now]]).

### Writes through a door

**Accepting writes.** A door accepts a write from whoever sends a head's set and its signature, provided that, judging by
the claims the door holds about the sealed view, a writer was allowed to make it: it's a set of the sealed anchor, signed
by `K` or by a key that `K` lets write (see [[#Writers' grants]]). A door that holds nothing about the view accepts
nothing. A request is at most 1 MiB, so a writer sends its blocks about 768 KiB at a time, including the set and signature
in each request. The door checks them every time, and keeps no state between requests. Each block is checked against its CID
and stored in the repo. The set and signature are stored only with the last request, so they're only present once everything
else is, and whatever takes them in finds them complete. The owner's node takes them in as part of keeping published anchors
current (see [[#Writing, as it is now]]).

**A friend's door** also keeps what's written. When it accepts the last request, the door acts, in turn, for each account in
its repo, other than its own, that has a key there, and for any account that keeps a manifest of the sealed view (as a
friend's account holding the vault does). For that account it keeps a manifest of the write's blocks, `{blocks}` without a
`view`, collecting the blocks over all the requests. So the vault's protected meshes hold the write, and the owner's
machines fetch it from them and take it in the next time they're running (see
[[Protected Meshes#Holding for a friend]]). The friend never unseals it: the friend has no read key and
holds only ciphertext. Meanwhile, readers at the friend's door see the write, and merge it with anything else that's new.

## Judging a sealed view

Inside a mesh, a view is judged against the mesh's grants. Its owner must be a user, so all judgement starts from the mesh's
first grant, and a key that the mesh has never mentioned owns no view (see [[Mesh#Visitors]]). A sealed view is instead
judged by itself:

- Its grants are those on its anchor that are signed by `K`, and by anyone to whom `K` gave `/anchor/grant`. They're judged
  like grants on anchors, with `K` as the owner. Every key simply counts as itself: there's no mesh, so there's no question of
  whether a key was a user.
- A set counts if it was signed by `K` or a key holding `/anchor/write`, and its writer's write access hadn't been removed in
  a way that excludes that set, as is the case today (see [[Grants#Taking write away]]).

This applies only to views whose owner key is named in a capability, or which the owner published. A key with no standing
doesn't gain a namespace on a machine just by signing things. Which sealed anchors a machine stores at all is a question of
durability, not of judgement.

## Reading

The holder of a capability:

1. fetches the heads of the sealed view from holders;
2. determines which ones count;
3. unseals the latest;
4. walks down the tree, deriving each node's key from its parent's key and the node's name or CID; and
5. checks each plaintext against its CID.

To ask a holder for a block, a reader proves that it knows the block's **access token** (see
[[Protected Meshes#Block access tokens]]).

Block access tokens are a matter of holders' policy rather than a secret: every holder and every past reader knows them. They
stop an honest holder from handing out ciphertext in bulk, for offline attack, to anyone who merely knows its CIDs. And they
let a friend's machine serve readers without consulting the owner's mesh. Holders only check them at the door, where
non-members fetch.

Holders can withhold data, by offering an old head as the latest or offering none, but they can't forge a head. A reader
remembers the head it last read and rejects an answer older than that (see [[#Remembered heads]]). Asking several holders at
once and taking the latest head that any of them offers isn't implemented yet.

## Writing

The holder of a write capability writes like any other writer of an anchor: it sets the plaintext anchor's value, seals the
path to each change under the current read key, and makes a head whose `prev` names the heads it read. Several writers create
forks, as with plaintext anchors, and nothing is rejected for that. Holders can't merge sealed heads, so they show the latest
one, as happens for any anchor whose heads aren't all directories (see [[Anchors and Names#Forks and merges]]).

### Merging

Merging an anchor's heads works out each set's conflicts from the sets that came before it (see
[[Anchors and Names#Forks and merges]]). A sealed view has its own history of sets, each of which has a plaintext tree as its
value. So a reader or writer merges using that history, as `Catalog::merge_history` does for any history it's given:

- `hk cap import` and `hk cap write` read every head, and if there's more than one, merge them in the repo, starting from the
  latest sets that the heads have in common. Only trees from that point onward are unsealed, with all head blocks fetched at
  once and each tree block fetched once, however many trees share it. The common heads are treated as the start of the
  history, so conflicts that existed before them aren't carried over; the owner's machines, which have the whole plaintext
  history, would carry them.
- A writer that has read this way writes on top of every head: its sealed set names all of them as `prev`, and its inner set
  names every plaintext set that they say they reflect. So a writer's head after a fork closes the fork, without needing the
  owner's machines. Its tree is the merge with the writer's edits included, not two separate writes.
- `hk cap import` reports how many heads it merged. A `read` with no repo to merge in reads the latest head, and reports how
  many others are forked from it.
- The owner's machines also merge as they take in writers' heads: the plaintext anchor forks as it would between two of the
  owner's own devices, its value is the merge, and their next head names every sealed head as `prev`.

Two writers that merge the same heads without making edits of their own produce the same tree and the same sealed blocks, each
in its own set. With edits, they fork again, and the next writer merges that fork. So forks converge instead of piling up.

Writing requires reading: a writer has to unseal in order to merge, and seals under the current read key. A write needs a
`prev`, so a *blind* write (made without reading) can't be a head. Something that only appends events without reading them is a
different kind of thing from an anchor (see [[#Open questions]]).

### What's given up

Compared with having a single authority, as Peergos has in each user's home server, the following is lost:

- **Atomic commits across anchors.** A move between two anchors is an addition followed by a removal, as when `mv` crosses a
  mount point (`EXDEV`). A crash between the two leaves the same blocks in both places, never in neither. A move within one
  anchor is a single set, so it's atomic.
- **Immediate removal of write access.** Removal takes effect wherever the grant has arrived, not instantly. A set that a
  revoked writer made before then stops counting wherever the grant reaches, as `stands` specifies, and a holder that withholds
  the grant can prolong this.
- **Reliable expiry.** Expiry of write access is judged by each judging machine's clock, and a writer states its own `at`. So an
  expired write permission is best followed by explicitly removing it. Expiry of read access means nothing without a new read
  key.
- **Recovery from a leaked `K`.** If `K` itself leaks, there's nothing above it that can revoke it. The owner publishes a new
  sealed anchor, with a new `K`, and hands out new capabilities.

## Revoking

A capability can't be taken back; it can only be made useless for new content. Whoever held the keys can still read whatever they
fetched.

- **Write.** `K` signs a grant removing `/anchor/write` from the capability's writer key, naming which of the writer's sets stand.
  No keys change, because a writer never held `K`.
- **Read.** The owner chooses a new read key and puts the old one in the next head's `past`. Content written afterwards is sealed
  under the new key. Entries that haven't changed since keep their ciphertext, with their node keys stored in their parent's
  `keys`, because the keys can no longer be derived. The remaining readers receive the new key in a sealed box addressed to their
  key. This is what a grant of `/anchor/read` to a key on a sealed anchor amounts to.
- **Everything, at once.** Sealing every entry again under the new key, and discarding the old ciphertext (`hk anchor forget`), is
  done only on explicit request, as discarding history always is (see [[Replication and Retention]]).
- **The anchor itself.** A revoked reader still knows the sealed view, so it can observe when heads are made and how big they are.
  Preventing that requires a new sealed anchor, with a new `K`.

If two machines change the read key at the same time, they create sibling heads, each with its own new key. The head that merges
them names one of the keys, and records the other in `past`.

## What holders learn

| What a holder can learn                                         | Holokeep                      | Peergos                          |
| --------------------------------------------------------------- | ----------------------------- | -------------------------------- |
| Block sizes, how many, when they change                         | Yes, to a size class          | Yes, to a size class             |
| How blocks link                                                 | No                            | No, but its label map is public  |
| Who owns a tree                                                 | No                            | Its owner proofs are public      |
| When heads are made, how many writers, the shape of their forks | Yes: sets are in the clear    | No: one signer, compare-and-swap |
| Which writer made each head                                     | A writer's key, not who it is | No                               |
| The grants on the anchor                                        | Yes                           | No                               |
| Which blocks were pushed together                               | Yes, by manifest              | Partly                           |
| That a path went back to earlier content                        | Yes: sealing is deterministic | No                               |

## Phases

The work is divided into phases, done in order, each useful on its own:

1. **Snapshots.** Done: the sealer, built on the vault's block format, with sealed nodes, derived keys and padding, and a capability
   for a fixed root without heads, exported to and read from a CAR. Test vectors.
2. **Sealed anchors, read-only.** Done: owner keys, heads, judging by `K`, sealing what has changed, manifests kept by the vault, kept
   current by the node, held by friends' protected meshes, read from a CAR or from a holder's door, and readers remembering heads.
3. **Mount points.** Done: sealed `mounts`, publishing what's mounted, reading through mount points, turning a folder into an anchor
   in order to share it, and capabilities for mounted anchors.
4. **Writing.** Done: the owner's machines write with writer keys that `K` allows to write, judged by `K`'s grants alone; write
   capabilities write heads to a door or a CAR; the owner's machines take them in and merge them; write access can be removed; readers
   and writers merge forks; and a friend's door keeps writes for the owner while the owner is away.
5. **Revoking read.** Done: new read keys by epoch, `keys` and `past`, readers managed through keyrings, resealing of whatever mounts a
   rekeyed anchor, and sealing everything again and forgetting the past on request.
6. **The vault as a capability.** Done, alongside the vault's own scheme: `hk protect soup` publishes the root anchor and what's mounted
   in it for its owner alone, and `hk protect recover` reads back every anchor the vault publishes after a recovery (see
   [[Protected Meshes#Protecting the soup]]). `hk protect add` remains, for protecting one DAG as it is.

## Open questions

- **Moves across anchors.** Anchors divide the soup into pieces that each have their own history. So a move across them is an addition
  and a removal, not a single event.
  - A compromise, not yet built: the addition's inner set records where the content moved from, and the removal's records where it moved
    to. This is stored inside the sealed inner set, so holders don't learn that the two sealed anchors are related. A reader with access to
    only one side still sees that a move happened. Naming the other side's *plaintext* set, rather than its sealed one, gives that reader
    nothing to look up, whereas a sealed set's CID would lead to its sealed view, and to the times and sizes of its heads.
  - Ordering a file's many moves doesn't need to depend on `at`. If an addition names, by CID, the set of the source anchor that it read,
    then it comes after that set by construction. So a file's moves form a causal chain, as in a Merkle clock.
  - The cost is a reference from one anchor's history into another's. That raises whether the reference keeps the other history alive (see
    [[Replication and Retention]]), and what it reveals to someone who can read only one side.
  - Something deeper, a single history across anchors with no divisions, is a goal, not a design.
- **Blind writes.** Something that only appends and can't read, such as a source of events or telemetry. It can't make a head, which needs
  `prev`. Claims are already written without reading what they're about, and judged wherever they're gathered. So perhaps an anchor's
  server or door could gather them into its heads, recording what it was given as it goes. That requires a way of delivering them to someone
  who can read, which holders aren't.
- Looking up heads proves knowledge of the read key. So a reader whose read key has been replaced can't watch new heads through a door, but one
  who kept the old read key can still be told the old heads.
- Witnesses: holders could countersign when they received a set, so that the time of a write doesn't rest only on its writer's word.
- Making `at` in sealed sets less precise, to reveal less about when the owner works.
- Whether `past` should chain back to the very first read key, or whether a new reader should see history only from the point where they were
  admitted.

Source: `src/cap.rs`, `src/vault.rs`, `src/dagcbor.rs`, `src/net/door.rs`, `src/net/node.rs` (`keep_published`), `src/main.rs`.
