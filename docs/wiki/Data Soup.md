**Data soup** is a storage model in which data has no location. Every
object is named by a hash of its content. Whichever drives and machines
happen to hold an object keep it. You organize objects by the
relationships between them (tags, anchors and links), not by where they
sit.

**Holokeep** is one implementation of the data soup. It's written in
Rust, and its command is `hk`.

This wiki documents how Holokeep works, in enough detail that you could
reimplement it or write software that interoperates with it. The wiki is
itself stored in the soup: it's an anchor named `wiki` in its author's
root, so editing the wiki is a way of using Holokeep. In the
Holokeep repository, `docs/design.md` explains why the design is the way it
is, and `docs/roadmap.md` says what's done and what isn't. This wiki is the reference.

## The core ideas

If you're new to Holokeep, these are the ideas the other pages build on.

- **Blocks.** All data is stored as *blocks*. A block is a string of
  bytes that never changes. Its name is the hash of those bytes. A large
  file is split into many blocks, and some blocks link to others, so
  together they form a graph (a *DAG*).
- **Claims.** Because blocks never change, anything that does change, or
  that relates one block to another, is said by a *claim*. A claim is a
  small block that says something about other blocks, such as "this is
  tagged `music`" or "keep this".
- **Anchors.** An *anchor* is a permanent name whose value can change. A
  claim sets what the anchor currently is. Watched files and directories,
  and the directories you create at the top of the mount, are anchors.
- **Keeping.** A block stays only while something says to keep it. A
  *keep* claim does that for a block and everything the block links to.
  Blocks that nothing keeps are eventually deleted (*collected*).
- **Nodes, users and meshes.** Each machine running Holokeep is a
  *node*. A *user* certifies the keys of their own devices. A *mesh* is a
  group of machines that copy blocks to each other, so that losing one
  machine doesn't lose the data.
- **The mount.** `hk mount` shows the soup as an ordinary filesystem, so
  other programs can read and write it.

## Pages

A good first reading order is [[Blocks and CIDs]], [[Claims]],
[[Anchors and Names]], [[Storage]], [[Keys and Users]], [[Mesh]] and
[[Replication and Retention]]. The other pages can be read as you need
them.

- [[Blocks and CIDs]]: what Holokeep stores and how it names it.
- [[Views]]: blocks read as what they mean, such as a file or a directory, and
  walking paths through them.
- [[Importing]]: how files and directories become UnixFS (the IPFS file
  format), producing the same result as Kubo (the reference IPFS
  implementation).
- [[Storage]]: how a node stores a block: its catalog, its volumes and
  the forms a block can take in them.
- [[Claims]]: the small blocks that say things about other blocks.
- [[Anchors and Names]]: names whose values change, the root anchor and
  `~/soup`.
- [[Keys and Users]]: devices, users, signatures, sealing (encrypting
  secrets) and accounts.
- [[Mesh]]: how machines join each other, how they connect, and every
  network protocol between them.
- [[Replication and Retention]]: how many copies there are, what could
  destroy them, trimming surplus copies and garbage collection.
- [[Replication as a Balance]]: how the number of copies settles where
  the value of a copy meets the cost of the space it takes.
- [[Cooperation]]: the share of a node's space that it gives to peers on
  Amino (the public IPFS network), according to each peer's credit (a
  design).
- [[Protected Meshes]]: vaults, encryption and recovery.
- [[Grants]]: who may do what in a mesh, recorded as a history of claims.
- [[Sharing]]: users sharing machines and data (partly planned).
- [[Capabilities]]: sharing data by giving someone a key, using encrypted
  data that no member needs to guard (snapshots are implemented; the rest
  is a design).
- [[Mount]]: the filesystem that shows the soup (built on FUSE, which
  lets an ordinary program provide a filesystem), and writing through it.
- [[Servers]]: anchors whose contents a running process produces on
  demand, over the 9P file protocol (works on one machine so far; the
  rest is a design).
- [[Rules]]: `.souprules` files, which say what happens to things made
  through the mount.
- [[Configuration]]: `config.toml`, which holds a node's settings and
  mounts, and how to run a node as a service.
- [[Git]]: storing git objects as `git-raw` blocks, and importing git
  repositories.
- [[Style Guide]]: how these pages are written.

## Vocabulary

The tables are in reading order: each definition mostly uses terms
defined above it.

### Data

| Term      | Meaning                                                                                                      |
| --------- | ------------------------------------------------------------------------------------------------------------ |
| block     | A string of bytes that never changes, named by its multihash.                                                |
| multihash | A hash of a block's bytes, together with which hash function made it and the hash's length.                  |
| codec     | A number saying how to decode a block's bytes.                                                               |
| CID       | A content identifier: a multihash plus a version and a codec. It names a block and says how to read it.      |
| link      | A reference from one block to another, by CID.                                                               |
| DAG       | A block together with everything it links to, directly or indirectly (a directed acyclic graph).             |
| git-raw   | The codec of git objects stored as blocks, which are named by git's SHA-1 hash.                              |

### Claims and anchors

| Term         | Meaning                                                                                                                                                                                         |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| claim        | A small block, encoded as dag-cbor (a binary data format), that says something about other blocks. Tags, keeps, sets and signatures are all claims.                                             |
| dissolved    | Said of a claim small enough that its CID contains the whole claim (an *identity* CID). It's stored as database rows, with no hash.                                                             |
| precipitated | Said of a claim stored as an ordinary block, named by its sha2-256 hash.                                                                                                                        |
| keep         | A claim saying to keep a DAG. Whatever nothing keeps is collected (deleted).                                                                                                                    |
| tomb         | A claim that retracts other claims.                                                                                                                                                             |
| anchor       | A permanent identity whose value changes. Claims of the type `set` give it its value.                                                                                                           |
| root anchor  | An account's top-level anchor. It's the top directory of `hk mount`.                                                                                                                            |
| view         | One user's version of an anchor: what the sets that count for that user say it is. A view is named by an anchor CID of its own; see [[Anchors and Names#Views]].                                |

### Storage

| Term    | Meaning                                                                                                                              |
| ------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| repo    | Everything one node stores: its catalog database and its volumes (in `~/.holokeep`).                                                 |
| volume  | A place where bytes are stored, such as a SQLite file, a flatfs directory (one file per block) or a drive.                           |
| catalog | A node's index of what its volumes hold.                                                                                             |
| form    | The way a volume stores a block: as database rows, as JSONB (SQLite's binary JSON), as raw bytes, as ranges of a file, or as deltas. |
| delta   | A block stored as pieces copied from another block's bytes, plus some bytes of its own.                                              |

### People and machines

| Term    | Meaning                                                                                                                                                                                                                                                                                |
| ------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| node    | One machine running Holokeep, named by its ed25519 public key. That key is also its peer ID in libp2p (the networking library).                                                                                                                                                        |
| user    | A *root key*, stored encrypted under a passphrase ("sealed"), that certifies the user's devices.                                                                                                                                                                                       |
| device  | A key that acts for a user, once the user's root has certified it: an account's key on a machine.                                                                                                                                                                                      |
| account | A user that a repo serves, identified by a numeric user ID (uid). The user is either one of the host machine's users, or a user with no login on that machine.                                                                                                                         |
| mesh    | A group of machines serving one or more users. In a *private* mesh, each user's blocks go only to the machines that host that user. In a *protected* mesh, the holders of a vault store its blocks.                                                                                     |
| vault   | An extra account that an account uses internally for the data it encrypts for friends to hold.                                                                                                                                                                                         |
| machine | A member of a mesh, named by the key in its `node.key` file, and trusted by every user of the mesh. In a mesh that uses grants, a machine is a key that has been given `/mesh/machine`. A machine is a device only until its owner's device is split from it.                                 |
| client  | A device that acts for its user through a member machine without being a member itself (planned; clients on the same computer already exist).                                                                                                                                           |
| credit  | How much a peer on Amino (the public IPFS network) is worth when it asks for something, judged by what it has given compared with what it has taken; see [[Cooperation#Credit]].                                                                                                       |

### Permissions

| Term     | Meaning                                                                                                                                                                                                               |
| -------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| grant    | A claim that gives or takes away *commands*, either in a mesh or on a user's view of an anchor. Each grant applies after the grants made before it; see [[Grants]].                                                   |
| command  | The thing a grant gives, written as a path starting at `/`. For a mesh: `/mesh/user`, `/mesh/machine` and `/mesh/grant`. For a view of an anchor: `/anchor/read`, `/anchor/write` and `/anchor/grant`.                |
| operator | A user who holds the command `/mesh`.                                                                                                                                                                                 |
| founder  | The user whose first grant names the mesh. The founder holds the command `/`, which covers everything.                                                                                                                |
| role     | A set of privileges that can be granted to users and to other roles, as in SQL (planned).                                                                                                                             |

### The mount

| Term        | Meaning                                                                                  |
| ----------- | ---------------------------------------------------------------------------------------- |
| mount point | A symlink that points to an anchor. The mount shows it as the anchor itself.             |
| rules file  | A `.souprules` file, which says what happens to things made in the directories below it. |

## Invariants

These are always true.

- A block is named by the hash of its bytes, and by nothing else.
- Blocks never change. Everything that can change is expressed with
  claims (specifically, `set` claims on anchors).
- Whatever you put in comes back out byte for byte, however it's stored.
- Holokeep uses standard CIDs and IPLD (the data model behind IPFS)
  throughout. A file gets the same CID here as in Kubo.
- Nothing is collected except as the retention rules say.
