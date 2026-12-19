Everything Holokeep stores is a block, and every block is named by a
content identifier (CID). This page describes both, how block contents
are decoded, and the archive format used to export them.

## Blocks and multihashes

A **block** is a finite string of bytes. A block is identified by its
**multihash**, which has three parts: a code saying which hash function
was used, the length of the digest (the hash's output), and the digest
itself. The code and the length are each written as an unsigned varint (a
variable-length integer, as the multiformats specifications define it).

Holokeep assumes that no hash function ever produces the same digest for
two different pieces of data it stores. The multihash is therefore the
primary key for a block everywhere.

- The supported functions are SHA-1, SHA-2 (256 and 512 bits), SHA-3,
  BLAKE2b-256, murmur3, and `identity` (code `0x00`). With `identity`,
  nothing is hashed: the digest *is* the data.
- A digest may be at most **128 bytes** long. This is the limit that
  IPIP-0512 (an IPFS specification proposal) sets for identity
  multihashes. No real hash function comes close to it.
- The same bytes hashed with two different hash functions count as two
  separate objects. A claim can say they're equivalent (a `same` claim;
  see [[Claims#Same]]).

## CIDs

A **CID** is a multihash with two things added: a version and a codec.
The **codec** says how to decode the block's bytes. The codec is *not*
part of the block's identity. Stores therefore look blocks up by
multihash, and separately index the CID prefixes (version and codec) that
each block has been seen under.

There are two CID versions:

- **CIDv0** is a sha2-256 multihash and nothing more, written in
  base58btc (these start with `Qm…`). Its codec is always dag-pb.
- **CIDv1** is `varint(1) varint(codec) multihash`. It's usually written
  in lower-case base32, prefixed with `b` to say which text encoding
  (*multibase*) is used (these often start with `bafy…`).

Holokeep preserves a CID's version: a link written as v0 stays v0 when
it's read and written again.

Varints inside CIDs and multihashes must be written as briefly as
possible, in at most 9 bytes (so values are below 2^63). The varints in
dag-pb's protobuf encoding are a different kind (LEB128). Holokeep reads
those leniently, up to 64 bits.

These are the codecs in use:

| Codec | Code | Used for |
|---|---|---|
| raw | `0x55` | The pieces of a file that hold its data (file leaves), encrypted blocks, and the names of simple tags. |
| dag-pb | `0x70` | UnixFS (the IPFS file format) files and directories. |
| dag-cbor | `0x71` | Claims, sealed (encrypted) keys, manifests and anchors. |
| dag-json | `0x0129` | Holokeep accepts and stores it but never produces it. |
| libp2p-key | `0x72` | Public keys, as an identity multihash of the key in protobuf form. |

### Short names

A CID is 59 characters or more, which wraps a listing's lines. Since 0.12.8,
when `hk` lists CIDs at a terminal, it shows only the last 12 characters of each.
This is the CID's **short name**. Every command that takes a CID takes a short
name too, or any other part of the CID's end from 8 characters up.

- **The end, not the start.** CIDs start alike: an anchor's first 21 characters
  are always the same. The end is the end of the hash, so 12 characters hold 56 to
  60 bits of it. It's also part of the CID as written, so searching for it finds
  the full one.
- **Only on this machine.** A short name is looked up among the blocks, claims and
  anchors that the repo knows of. It means nothing anywhere else, so claims,
  settings, capabilities and messages always hold the full CID.
- **If several match**, the command refuses, and prints each one in full.
- **Paths come first.** A name that's a path in the soup is read as that path.
  Anything with a `/` in it is only ever a path.
- **In the mount**, `cid/<short>` and `anchors/<short>` are symlinks to the full
  CID (since 0.12.10): see [[Mount]].
- **Indexed by their end** (since 0.13.0). Finding one by 12 characters or more is a
  lookup. With 8 to 11 characters, every hash the repo knows is read, up to a second
  for a million.

Some CIDs have no short name, and are always shown in full. A CIDv0 isn't in
base32. [[#Identity CIDs]] end in their contents, not in a hash: a claim about a
block can end just as the block's CID does, and all of a user's views of anchors
end in that user's key. Anchors themselves do have short names, because they end
in random bytes.

Output that's piped or redirected holds full CIDs, so scripts see what they always
did. `--full` gives the same at a terminal. A command whose whole answer is one
CID, such as `hk anchor new`, prints it in full, as does `hk add`, because you
might take it elsewhere. `hk block where <short name>` shows the full CID of a
block.

Peer IDs are shortened in the same listings, to the name the key goes by (see
[[Claims#Names]]).

Times in these listings are shortened the same way: `3d ago` at a terminal,
seconds since the epoch otherwise.

## Identity CIDs

An **identity CID** uses the `identity` hash function, so it holds its
whole block inside itself. Holokeep uses identity CIDs where the content
is tiny and naming it shouldn't require hashing:

- **Simple tags** (tags that are only a name): a raw identity CID of the
  tag's name in UTF-8. This is the same CID that
  `ipfs add --inline --raw-leaves` makes from the name.
- **Anchors** (permanent identities with changing values; see
  [[Anchors and Names]]): a dag-cbor identity CID of
  `{"anchor": <16 bytes>}`.
- **Dissolved claims**: a claim that has one target and encodes to 128
  bytes or less (see [[Claims]]).
- **Keys**: a libp2p-key identity CID of the ed25519 public key in
  protobuf form (`08 01 12 20`, then 32 bytes). As a result, a node's key
  and its peer ID (its address on the network) are the same thing.

## Codecs

Every codec decodes into, and encodes from, one common data model, taken
from IPLD (the data model behind IPFS). Its value types are null, bool,
integer, float, string, bytes, list, map and link. Integers are 128-bit
(i128), so dag-cbor's full range of −2^64 … 2^64−1 fits.

Decoding is strict. Duplicate map keys, NaN, indefinite lengths and
malformed CIDs are all errors.

Each codec has one **canonical** way to write any given value. Input that
is valid but not canonical (unsorted keys, padded integers, short floats,
extra whitespace) still decodes, but the decoder *reports* that it wasn't
canonical. This matters because the specialized stores accept only
canonical blocks (see [[Storage]]).

Values may be nested at most 256 levels deep.

- **dag-cbor** is canonical as the IPLD specification defines it: map keys
  are sorted by length and then byte by byte, integers are written as
  briefly as possible, floats are 64-bit, and a link is CBOR tag 42
  followed by the CID with a leading `0x00` byte.
- **dag-json** follows the specification in the places where existing
  implementations disagree with each other. A float with a whole value
  keeps its `.0`, big integers stay integers, and only the two map shapes
  `{"/": string}` and `{"/": {"bytes": string}}` are reserved.
- **dag-pb** has its own strict codec for its two structures, PBNode and
  PBLink. In the data model, it's a map of `Links` and `Data`. UnixFS is built on
  top of it: see [[Views]].

All three codecs pass every test case in `ipld/codec-fixtures`. The
dag-cbor and dag-json codecs are also differentially fuzzed: they're fed
random input and their results compared with those of the independent
libraries `serde_ipld_dagcbor` and `serde_ipld_dagjson`.

## CAR files

A **CAR file** is an archive holding many blocks.

`hk dag export` writes a CAR of version 1 (CARv1) that is byte for byte
what `ipfs dag export` writes. It walks the DAG depth first and writes
each block the first time it reaches it.

`hk dag import` reads CARv1 and CARv2. It verifies every block against its
CID. It limits section sizes the same way go-car (the Go CAR library)
does: 8 MiB per section and 32 MiB for headers. It ignores the index that
a CARv2 file may contain.

### Exporting claims

`hk dag export --claims` writes the same CAR, followed by the claims about
what's in it. Each claim is a section of its own, so any CAR reader can
read the file. A precipitated claim (one stored as an ordinary block) is
written under its hash. A dissolved claim (one small enough to be held in
its identity CID) is written under that CID, with the claim as the block.
The claim sections are sorted by the bytes of their CIDs.

These claims are included:

- Claims that target a block being written, and the claims about those
  claims, to any depth. Claims about claims include their signatures and
  their tombs (claims that retract them). A dissolved claim that has been
  tombed no longer exists, so its tomb is included in its place.
- For each signature, the claims about the signing key: its certificates,
  and the claims about those. The earlier signatures in the same signature
  chain are not included.
- Only claims that the exporting account can see. A `set` claim whose
  value is a block being written is not included on that account alone,
  because the set belongs to its anchor, not to the value. A signature can
  cover several claims. The other claims it covers are not included, even
  though the signature names them, so a dissolved one can still be read
  from its CID there.

The export follows an anchor that it reaches, whether through a link or
through a mount point (a symlink to an anchor), to the anchor's current
value. Exporting the DAG under an account's root anchor therefore exports
the account's whole soup. The claims then include every `set`, so the file
still records what each anchor used to be. With `--history`, the export
also follows each anchor to its earlier values; any of those that aren't
here are skipped and counted.

Anything that isn't on this machine is fetched through the running node as
the export reaches it, so data that only another mesh member holds is
included too. If something can't be obtained, the export fails. There are
two exceptions: an older version of an anchor, or a block
[[Replication and Retention#Lost blocks|reported lost]]. In those cases
the export continues, and counts the missing block together with the
claims about it.

A plain `hk dag export`, without `--claims`, prints to stderr how many
claims it left out.

### Importing claims

`hk dag import` treats claims like any other block. A claim only *counts*
(has any effect) if it's signed by a key that the repo's user has
authorized. A fresh repo's user is its own device key, so it stores
imported claims only as data until it joins the user who signed them.

### The sealed root key

`--sealed-root` adds the user's root key to the file, in its
[[Keys and Users#The sealed root|sealed]] (passphrase-encrypted) form,
together with what keeps it. The export fails if there's no sealed root
key. This option is never on by default, because anyone who has the file
can try passphrases against the key offline.

With such a file, `hk device restore` opens the root key with the
passphrase, certifies the current device and joins that user. No other
device is needed. Two keys are never included: a vault's key, and the
swarm key (the secret that admits machines to the mesh's network). Inviting
a machine after restoring this way therefore creates a new mesh rather than
rejoining the old one.

Source: `src/multihash.rs`, `src/cid/`, `src/dagcbor.rs`, `src/dagjson.rs`, `src/pb.rs`, `src/car.rs`.
