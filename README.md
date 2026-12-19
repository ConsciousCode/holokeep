# Holokeep

[<picture><source srcset="./static/AI-X-dark.svg" media="(prefers-color-scheme: dark)"><img src="./static/AI-X-light.svg" alt="AI:X" width="auto" height="32"></picture>](https://0rwx.com/) [![CC BY-SA 4.0][cc-by-sa-image]][cc-by-sa]

[cc-by-sa]: http://creativecommons.org/licenses/by-sa/4.0/
[cc-by-sa-image]: https://licensebuttons.net/l/by-sa/4.0/88x31.png

Conventional filesystems are incredibly useful. They provide a unified interface for coordinating impossibly heterogeneous data in the form of "files" across multiple systems. However, the cost of this utility is the tyranny of *location*. A file must always "live" somewhere under a rigid ontology communicated by hierarchical directories. Does the album name or the year it was released come first? Where do you put a "School" folder? They must have a unique name even when that name would be meaningless - "Cat.jpg", "Cat (1).jpg", "Cat (1)-backup.jpg", "Cat (1) (1).jpg". Placing a file entails a decision about which drive it exists within, tying its lifetime to the health of the drive itself. There is no formal way to tie a backup to its file, particularly when that file is edited. Given long enough, any filesystem succumbs to entropy and the only choices are to give up or continue pushing the boulder against the gravity of decay.

What if files didn't have a location? They could be pure objects identified by their content found by their intrinsic attributes. They could exist on any of your drives, computers, or even your friends' computers without worry that anything had changed. They could be in multiple locations at once so you don't have to worry about drive failure.

This is **data soup**, a content-addressable storage model where location is not tied to an object's identity or meaning. The name anchors intuition to data as a fluid which flows to fill the shape of its container, its particles roughly fungible at a high level, with larger chunks (files and objects) suspended in it and no identifiable location for anything. Objects are identified by their content and organized through relationships, not paths or hosts. The medium is homeostatic through anti-entropy replication and stochastic garbage collection acting in tension to return to a steady state. Semantics are contextual and relational; applications interpret objects in terms of the local graph of links and descriptors that surround them.

**Holokeep** is a particular implementation of this storage model.

- [Status](#status)
- [Vision](#vision)
- [Principles](#principles)
- [Architecture](#architecture)
  - [Identity](#identity)
  - [Physical: blockstores](#physical-blockstores)
  - [Data model and codecs](#data-model-and-codecs)
  - [Linking: claims](#linking-claims)
  - [Retention](#retention)
  - [Replication and transport](#replication-and-transport)
- [Roadmap](#roadmap)
- [Open questions](#open-questions)
- [Development](#development)

## Status

Holokeep is early. What exists is the content-addressing core, each piece checked against an independent implementation (the reference is the [wiki](docs/wiki/Data%20Soup.md)):

- **Import**: `hk add` turns files and directories into UnixFSv1 with CIDs identical to Kubo's `ipfs add` under the `unixfs-v1-2025` profile, including chunked files, nested directories, symlinks and HAMT-sharded directories.
- **CIDs and multihashes**: v0 and v1; SHA-1, SHA-2, SHA-3, BLAKE2b-256 and murmur3 (no identity hash yet).
- **Codecs**: dag-pb, dag-cbor and dag-json, strict and canonical, passing all of [ipld/codec-fixtures](https://github.com/ipld/codec-fixtures) and differential fuzzing against `serde_ipld_dagcbor`/`serde_ipld_dagjson`.
- **Storage and retrieval**: `hk add` stores into a repo where a routing store sorts blocks by structure: UnixFS nodes as rows, dag-cbor and dag-json as queryable JSONB, large blocks and whole files in a flatfs-style sharded directory, file leaves as ranges of whole files kept there (or left in place with `--nocopy`), and everything else as raw bytes. `hk cat`/`hk get` read them back out, checked against the original files, and `hk mount` shows the soup as a filesystem (FUSE): the account's root anchor, what it names, beside `cid/<cid>`, `anchors/<anchor>`, writable, and `tags/<tag>/<cid>`.
- **Interchange**: `hk dag export` writes a DAG as a CARv1 byte-for-byte identical to `ipfs dag export`, or with `--claims` that and then what's said of it, and `hk dag import` reads CARv1 and CARv2 files, Kubo's included, verifying every block. Legacy CIDv0 DAGs round-trip unchanged.

Nodes can join a private mesh (`hk node`) and fetch blocks from each other, so any file in the repo can be read from any running node, and they keep each other's blocks replicated, counting the risks each copy shares, so a block isn't one disk failure from being lost; see the [roadmap](#roadmap) for what isn't done.

## Vision

- **Short-term**: Treat my data like a tiny data lake without having to know "where" anything is and without ever having to configure replication or redundancy. From any node in the network, all files are accessible even if they don't "live" with that node. I just add 5 computers to my network and they automatically figure out which hard drives get which blobs to maintain a default 3x replication. It needs to be robust to changing network topologies so I can keep my laptop as part of it even as it connects and disconnects. Compare this to other distributed filesystems like Ceph where nodes are expected to be always-on and NFS where data lives in one server.
- **Mid-term**: Imports act as a local cache of external data repositories and applications to eventually support the long-term vision where those applications provide the blocks directly without needing an import step.
- **Long-term**: Re-imagine the internet as one enormous global filesystem that everyone is a part of. Personal files are invisible to everyone unless shared, and there's a shift in applications from storing user data in proprietary servers to storing data within the user's own data sectors with BAT-style permissions. Compare this to DNS/HTTP: DNS decentralizes authority over *names*, data soup decentralizes authority over *state*.

Hardware becomes like a hermit crab's shell: discard the old, move into the new, renovate, and grow into it. Adding a machine to a mesh makes it yours; it receives your identity.

### Use cases

- Personal archive
- Stochastic replication
- Social data sharing
- Distributed application hosting
- General transport via anchor mounts: mount arbitrary RPC servers on anchors to be serviced by nodes, à la 9P. This could let you access a node's local filesystem and facilities through the DAG.
  - An intuition pump for it, besides 9P: [Solaris doors](https://en.wikipedia.org/wiki/Doors_(computing)). A server process creates a door and `fattach`es it to a path; a client opens the path and `door_call`s it, a synchronous call the kernel hands straight to the server, arguments and file descriptors and all. The path is only where to find it, and the descriptor is a capability, passable to anyone over another door. An anchor a node services would be the path, and what's handed out the capability. This isn't what `hk node run --door` means: that door is a swarm outsiders read capabilities at, not a call into a server.

### Prior art

- **[Perkeep](https://perkeep.org/doc/)**: archival object focus, importing, blob server abstractions, permanodes (anchors).
- **[IPFS/IPLD](https://ipld.io/docs/)**: protocols, formats, CIDs, libp2p plumbing.
- **[Nayuki's tag-based file organization](https://www.nayuki.io/page/designing-better-file-organization-around-tags-not-hierarchies)**: backreference indexing, tagging as the core organizational principle, tables as a compact representation of object classes.
- **[Peergos](https://book.peergos.org/)**: BATs for hierarchical access control via semi-trusted nodes.

More reading is collected in [RESEARCH.md](RESEARCH.md).

## Principles

### Invariants

What Holokeep guarantees, whatever the configuration.

- **Identity is content.** A block is named by the hash of its bytes, nothing else. Location, ownership and meaning are never part of identity.
- **Immutability.** Blocks never change; mutability is layered on top through claims.
- **No silent loss.** A block is only collected under the [retention](#retention) rules, never because of where it happens to be stored.
- **Round-trip fidelity.** Whatever bytes go in come back out exactly, however a blockstore chooses to represent them.
- **Ecosystem compatibility.** Holokeep produces and accepts standard CIDs and IPLD blocks; the public IPFS network is a subset of the repository.

### Defaults

What happens unless configured otherwise.

- **Private and user-owned.** Imported blocks are private and never announced publicly unless shared.
- **Replicated.** Objects are stochastically replicated within the private mesh, 3x by default.
- **Scales either way.** Works with however many, or few, nodes you add.
- **Kubo-compatible import.** Files import with Kubo's `unixfs-v1-2025` profile, so the same file gets the same CID in Holokeep and in IPFS.

### Design stances

The opinions which shape the design.

- **Location-free.** Objects "live" in multiple possibly remote locations but can be accessed from anywhere within the mesh without the user knowing where they are.
- **Relational, not hierarchical.** Organization is through tags, attributes and backreferences; hierarchy is available where it's actually wanted.
- **Consume the universe, import everything.** It can take any data you throw at it and sort the mess later.
- **Privacy needs exactly one of permissioned or cryptographic security.** The private tier is permissioned, the protected tier is cryptographic, the public tier is neither.
- **Trust is an optimization.** Trusted peers skip work (verification, encryption) that untrusted ones require.
- **AP, not CP.** A partitioned node is indistinguishable from a dead one, so every mutable structure must be merge-shaped: read-your-writes on the local node, eventual consistency everywhere else, convergence via anti-entropy.
- **Waste no bytes.** Storage is shaped by what blocks *are*: a tag is a row, not a file in a sharded directory.
- **Nothing's forgotten unasked.** Whether old versions are worth keeping can't be told from outside, as they may be big or small, useful or not, so an anchor's history stays until you say otherwise, and deleted files with it, as with [Venti](https://en.wikipedia.org/wiki/Venti). Letting go of the past is explicit (`hk anchor forget`).
- **A transaction is as big as validity needs.** The smallest unit of a transaction need only be what it takes to keep states valid: a leaf nothing refers to yet can land on its own, so a big import needn't be all or nothing, and needn't hold up everything beside it. Batching more is for speed, not tidiness.

### Non-goals

Not a blockchain. Not Byzantine-fault-tolerant against malicious mesh members. Not a POSIX filesystem. Not low-latency block storage. No availability guarantee during total partition.

## Architecture

The system is layered:

- **Physical**: Each node has one or more blockstores mapping multihashes to blocks. These are dumb by design and do not track user ownership.
- **Logical**: Nodes track which blocks each user owns in their repository ("repo") and make a best effort to restrict access to the blocks users actually control. Users are coordinated by DID and their documents, authenticated by public key.
- **Linking**: Within a user's repo, indexes track which blocks reference which, the basis of mutable anchoring, tagging and collections. At any given moment these indexes might be incomplete or spread across multiple nodes, but a node tries to aggregate the totality of any given block's indexes within its blockstores.
- **Transport**: Private, protected and public tiers of peer-to-peer replication; see [replication and transport](#replication-and-transport).

### Identity

A block is a finite sequence of bytes. Blocks are addressed by multihashes, where each multihash encodes a choice of hash function and a digest of the block's bytes. For any fixed hash function, the system treats the hash as injective over all blocks it will store so that, operationally, each multihash acts as its primary key and hash collisions are treated as impossible for all practical purposes.

Two multihashes may, by design, refer to the same block (for example, when using different hash functions) and Holokeep makes the opinionated assertion that these constitute distinct logical objects, even if they share physical storage. Equivalence between different multihashes with the same preimage is deferred to the relational layer (`Same` claims).

A CID adds a version and a codec to the multihash: a claim about how to interpret the bytes, not part of their identity. Blockstores key by multihash, as Kubo's does, and the CID prefixes a block has been seen with are indexed alongside it. References are by multihash too, so a link written as CIDv0 and one written as CIDv1 are backreferences to the same block.

Within a database, multihashes are **interned**: one table holds each multihash once, and everything else (placement, CID prefixes, stores' rows, link targets) refers to it by integer id. Knowing a multihash doesn't mean having its block: a link to something not yet fetched still gets an id, so "what's linked but missing" is a plain query.

Design decisions:

- `Multihash<D>` is generic over its digest storage (fixed arrays, inline buffers, boxed slices) rather than the ecosystem's `Multihash<usize>`, and `AnyCid` preserves a CID's version through round trips.
- **Ids are local; multihashes are the interchange format.** An interned id means nothing outside its database, so ids never cross a trait boundary or the network, and each database pays for its own copy of the multihashes it knows. Assuming every store is a local SQLite database that could be attached to the others is what broke the original prototype: repos have to scale to distant stores.
- Digests are capped at 128 bytes, the limit IPIP-0512 sets for identity multihashes; no real hash function comes close.
- Varints follow two specs. Protobuf (dag-pb) varints are LEB128 up to 64 bits, read leniently. Multiformats varints (CIDs, multihashes) must be minimal and at most 9 bytes, so codes and lengths stop at 2^63 - 1; `varint::read_minimal` enforces this, as the ecosystem's `cid` crate does. A CID with a larger code can be constructed but won't decode again; no real codec comes close.

### Physical: blockstores

Following Nayuki's "externalized relational database", where *a file corresponds to a database row and its schema to which table the row belongs in*, blockstores are **specialized**: each may restrict which blocks it accepts and represent them however suits their structure. A generic store accepts arbitrary bytes; a tag store accepts only tag claims and keeps them as literal rows in a table, rather than blobs in a sharded directory with ad-hoc indexing on top.

This is a more granular take on Perkeep's blob servers, leaning into Rust's trait-oriented style. Rather than one blob server interface, capabilities are separate traits, and a store implements whichever it can:

| Trait | Capability |
|---|---|
| `BlockIndex` | Does the store have a block, and enumerate what it has |
| `BlockSource` | Get a block's bytes |
| `BlockStore` | Put a block, optionally saying where its bytes came from |
| `RefIndex` | Which blocks reference a given block (backreferences) |

…and a zoo of extensions to come. A read-only archive is a `BlockSource` and `BlockIndex` without `BlockStore`; an index rebuilt from other stores is a `RefIndex` with no blocks at all.

**Where blocks live is separate from how they're kept.** A *repository* is one logical whole spread over one or more *nodes*, whole computers in the p2p network, each an access point onto all of it with no main one. A node's *catalog* indexes its *volumes*: places bytes are kept (a SQLite file, a flatfs directory, a drive, a cloud bucket). A volume holds one or more logical blockstores, each in a *form*, how it breaks a block down: UnixFS nodes as rows, claims as rows, IPLD as JSONB, raw bytes, file ranges. In LVM terms a volume is a PV, a node's catalog over its volumes the VG, and the repository the LV; forms are filesystem formats. Most of LVM's complexity goes away, since every block is immutable and relocatable: moving one is copying it by multihash and updating placement.

- *Structure in the catalog, bulk in volumes.* Everything but raw leaves (UnixFS nodes, claims, IPLD) is small, and it's what's queried, so the catalog's own database is a volume holding it; other volumes mostly hold leaves and whole files. A node makes a best effort to know every backreference to the blocks it holds, which this makes possible even while the bytes are on a drive that isn't plugged in. One blockstore can be both catalog and volume, as the repo's database is.
- *Volumes are shareable*, unlike most, so each carries a stable random label in itself (a row in its database, a `VOLUME` file in its directory), and any catalog opening it knows it for the same volume. Placement is many-to-many, so a block can be on several volumes, and any readable copy serves it.
- *Blocks are replicated, never rows.* Copying to another volume is a put by multihash, which that volume breaks down into whatever forms it supports (a flatfs directory only raw). No device syncs another's rows, so rows never have to agree across schemas, interning or versions.
- *Catching up without a log.* Writers tell the other nodes what they wrote, the same best-effort path backreferences take; a catalog opening a shared volume only has to notice what it wasn't told. A flatfs directory does that by its shards' mtimes, which change whenever a blob is added or removed: the catalog records each shard's mtime when it lists it, and on opening lists again only those whose mtime is anything else, which catches deletes too. It compares the writer's own timestamps rather than its own clock, so machines whose clocks disagree don't matter, and a shard changed within two seconds of being listed (FAT's mtime granularity) is listed again next time regardless. A SQLite volume keeps a 64-bit generation instead: triggers on each form's table stamp a block's row in `generations` with one more than the latest whenever it arrives or leaves, so whatever writes to the database is stamped, another node or a hand-written `DELETE`. The catalog keeps the latest generation it's seen per volume, and what's changed is `WHERE generation > n`. It's a row per block rather than a log of changes, and a block that leaves keeps its row, marked gone, so readers see it go. Dissolved claims have no multihash, so they're stamped by their rows in `claim_generations`, from the same generations; one leaves only by being tombed, and readers learn that from the tomb, stamped like any other claim. The volume carries `block_cids` for its blocks too, so a catalog catching up can read links even of blocks kept as raw bytes, and it keeps a copy of whatever structure (UnixFS nodes, claims, IPLD) arrives, so it's queried locally, and a tomb takes effect.
- *Durability is counted in shared risks.* Each volume has a set of risks, anything whose failure takes every volume sharing it. Some are found where it's mounted: each physical disk under its filesystem (`disk:`), found through sysfs past partitions, LVM, RAID and encryption, by WWID or serial number, which stay the same wherever a drive is plugged in, with a mirror's disks as one risk since it takes both; the machine (`host:`, by machine id) for disks inside it rather than on USB; and for a filesystem on no disk, its mount source (`nfs4:server:/data`). Device numbers wouldn't do (a USB drive's changes between mounts), and neither they nor filesystem UUIDs know that two filesystems on one disk fail together. The rest can't be found in general, so they're said: `hk volume risk add <name> home` for the house a drive and a laptop are both in, or a person, a cloud account. Every volume also risks itself. A block's safety is how many risks would have to fail to lose every copy, the smallest set touching every copy's risks, so copies sharing a disk or a house count as one against it. `hk dag health` reports it. Where a node's copies go among its own volumes is the balance's (see *Copies as a balance*): a second copy on another of its disks when no other member will take one, never on a disk that holds one already. `hk volume copy <name> [cid...]` copies to a volume regardless, the DAGs under the CIDs or everything, to carry blocks to another machine. Claims about what's copied go with it, and the tombs retracting them, so tags go where what they tag does. Dissolved claims aren't blocks: they go to a database volume with what they're about.
- *Watched files are provisional mounts*: a file or directory watched (`hk watch add`) is imported in place and mounted on an anchor, and set claims on the anchor say what it is now. The mount, its path and how it was imported, is known only to the node with the file, never entering the soup, so nothing comes to depend on the path and exporting can't leak it; when it changes, the daemon imports it again on a thread of its own and a new set moves the anchor to the new version, an implicit history, closer to git's refs and commits than to Kubo's filestore. The anchor holds every version it's had till `hk anchor forget` says otherwise, as any anchor does, though an old version of a file imported in place lives on only where it was copied, since the file itself has moved on; a keep of the anchor says how many copies are wanted. Changes are noticed now (an inotify watch on each directory watched and each file's directory while the node runs, which it does in a repo in no mesh yet too, alone, for this and collecting, a sample each trickle tick, and a sweep in the background at startup); what's noticed is forgotten and said so, and members make up the copies. The history is of names, not contents: old versions' bytes are gone unless something copied them, and even the names last only as long as nodes retain the claims recording them. Losing an external file isn't a real loss, since it was always provisional. What a watched directory's `.souprules` files, the root's and the built-in rules say to `skip`, such as downloads under way (`*.part`, `*.crdownload`), isn't imported; a file unchanged since it was last imported, by its fingerprint, is taken for what it was without being read again. `hk watch ls` lists what's watched, and how much of it has gone stale, `--files` each file; `hk watch rm` stops watching, whatever state it's in, leaving the anchor as it was. `hk add --nocopy` is Kubo's filestore alone: in place, with no anchor and nothing watched.
- *Writing to an anchor is an overlay mount*: through `hk mount`, `anchors/<anchor>` is writable. A file opened to write is made in the anchor's work directory (`work/<anchor>/` in the repo) as big as it is, and copied from what the anchor had as it's read and written, a 1 MiB chunk at a time, the chunks a read or write is in first and the rest in the background, so a big file, even one only on another node, is written to at once; a chunk's marked copied before anything's written to it, so one that isn't is the anchor's still, and an interrupted mount picks up where it left off. What's made there goes there; what the anchor had and no longer shows, removed or renamed away, is said by *marks* on the anchor's paths: gone, or a block already in the soup, so renaming something big copies nothing. Once nothing of the anchor's is open to write and it's been quiet a second, the overlay's imported, the work directory in place like any mount and only the directories over what changed rebuilt, from their entries the way the importer always builds them, so the anchor's what `hk add` of the tree as it now is would make, and it's set once for a burst like an editor's save. An anchor can be a file as well as a directory: its work file is then the anchor's whole content, and since an editor saves by writing a file beside it and renaming that over it, `anchors/` takes loose files that are no anchor, renamed over a file anchor to become what it is. Anchors themselves can't be moved or removed. Unmounting commits what's left, and mounting again what an interrupted mount didn't. The work directory is what's written, so its files back the new versions' leaves, and the history is a mount's: names, and members' copies.
- *Names are a root anchor's*: the top of `hk mount` is the account's root anchor, an anchor like any other, found from the key it acts for (the anchor whose nonce is a hash of it), so every device of a user finds the same one and no claim need say which. It's the traditional filesystem inside the soup rather than around it: an ordinary UnixFS directory, written to as any anchor, where a directory made at the top is a new anchor, named with a symlink to `/anchors/<anchor>`. A name is bound to an anchor, not to what it is, so the root changes only when a name does, each anchor keeping its own history, and what everything was at a time is the claims' to say rather than one root hash's. Names are petnames, the account's own: anchors are global and secure, names readable and local, so two users' `wiki`s don't collide, and sharing one is giving its anchor to be named however the other likes. A symlink to `/anchors/…` is shown as to that anchor where the soup's mounted, and one made there, or through a name of the root's, is kept that way, so links survive mounting elsewhere. `cid`, `anchors` and `tags` sit beside the names, as `/proc` does in `/`. Making a mesh keeps what the repo named, but a repo joining one takes the user's root as the mesh has it, what it named before still its old root anchor's, until concurrent edits can be merged.

**Specialized stores must manifest exact bytes.** A store which keeps blocks as rows rather than bytes has to regenerate each block byte-for-byte, or its CID breaks. So a specialized store admits only blocks whose decoded form re-encodes identically, ie canonical blocks. Anything valid but non-canonical falls through to a generic store, which keeps raw bytes. This is why the codecs report canonicity (`dagcbor::from_slice_canon` and friends) rather than just accepting or rejecting: it's the admission test.

For now admission is checked by round trip: parse, re-encode, compare. That's verification where "parse, don't verify" should hold. Within one executable, a strict parser that only accepts canonical encodings proves the bytes can be rebuilt by construction, and the round trip becomes a debug assertion. Across trust boundaries (other stores, peers) blocks are verified regardless.

Indexes are rebuildable in the sense that *an* index can always be built from the stores, not that every table is disposable as in Perkeep. The interned multihashes are primary data; which store holds each block is derived. If a block turns up missing under one hash function, it may be worth trying the others in common use, though with two or three likely hashes that's probably more caution than it's worth.

Implemented so far (`src/store/`), in the repo's SQLite file and its shards directory:

- **`Db`** owns the interned `multihashes` table every store refers to. Foreign keys stop a multihash from being deleted while anything refers to it, so an id is never reused under a reference.
- **`Catalog`** offers each block to its volumes' stores in a placement order and indexes which took it (`blocks (block, volume, form)`), along with every CID prefix the block was put under (`block_cids`). The standard placement is the database's specialized forms, then the shards for anything large, then the database's raw store. It knows of volumes which aren't attached (`volumes`, by label, with where each was last seen): their blocks are still present and linked to, but reading one fails as `Unattached`. Opening a repo attaches each volume found where it was last seen carrying its label, so an unmounted drive, or something else mounted in its place, stays detached, then catches up with what other nodes wrote to them (`Store::catch_up`). Volumes added to keep copies take any block, since they're for durability rather than placement. It verifies every block against its CID on the way out, can `reindex` placement from the attached volumes, keeping what it knows of the rest, runs an import as one transaction, and is itself a `Store`, so catalogs nest. `hk repo stat` counts blocks by volume and form, and `hk repo compact` gives databases' free pages back.
- **`OffsetStore`** keeps blocks as (blob, offset, length) ranges, so a file's contents are stored once, as itself. A blob is a whole file named by its multihash, and that multihash is the range's identity: a block is served from any copy of its blob, whether kept in the repo's shards or found at a path imported in place with `hk add --nocopy`. It admits only raw blocks put with a `Provenance::FileRange`, which the importer attaches to each leaf it reads. A file's multihash isn't known until all of it has been read, so the sink importing it hashes the leaves as they go by, in one pass, and `settle`s the file's pending ranges once it knows. External files are the user's and may change: each is recorded with a fingerprint (size, mtime, inode), which must hold from the start of its import to the end and afterwards for its ranges to be served; when no copy of a blob is readable, reads fail as `Stale` or `Missing` rather than returning the wrong bytes.
- **`ShardStore`** is a volume of its own, in the `flatfs` form. It keeps blobs too large to be worth keeping in SQLite, over 64 KiB at its default 4 KiB pages ([Internal Versus External BLOBs](https://sqlite.org/intern-v-extern-blob.html)), as files in a sharded directory laid out as Kubo's flatfs: named by multihash in base32upper with no multibase prefix, sharded `next-to-last/2`, so a blob's name checks its bytes without the database. It serves two cases: any large block, such as those pieced together from the network, and whole files, which plain `hk add` (`Copying`) writes into a temporary file as their leaves go by, so their leaves become ranges of it and stay contiguous on disk. A file is kept whole once it has more than one leaf and more than 64 KiB; until then its leaves are held back, and a smaller file is copied block by block. `shard_files` caches what's in the directory, just blob and size, so reads needn't touch the filesystem to find a blob; reindexing rebuilds it from the directory. Kept files aren't blocks: `shard_roots` records which UnixFS roots each was imported as, and a kept file none of whose leaves landed in it is let go. One that only some leaves are let go of keeps the rest where they are, with a hole punched where each was, under a name of its own in `.parts`.
- **`UnixfsStore`** keeps UnixFS nodes as a node row and link rows, admitting only nodes it can manifest exactly: every link named and sized, Kubo's field order, a file's mode and mtime as columns. A link row is the target's id plus the CID prefix it was written with, and link rows double as a `RefIndex` by multihash. A HAMT shard's link names are split into the bucket and the entry's name, so entries are named the same whether their directory is sharded or not, and the `unixfs_entries` view lists every directory's entries alike, descending through sub-shards: `SELECT directory FROM unixfs_entries WHERE name = CAST('notes.txt' AS BLOB)` finds a file in any directory. Every node `hk add` makes lands here; of the 17 dag-pb blocks in codec-fixtures, the 2 in Kubo's form do.
- **`IpldStore`** keeps dag-cbor and dag-json blocks as SQLite JSONB in dag-json form (links `{"/": "<CID>"}`, bytes `{"/": {"bytes": …}}`), so their contents can be queried in place, eg `WHERE data ->> '$.name' = …`. A block is admitted only if what SQLite hands back manifests it exactly, which excludes non-canonical encodings and the data dag-json can't express (a map whose only key is `/` with a string value). Links are also kept as rows by interned multihash, as a `RefIndex`. All 256 dag-cbor and dag-json blocks in codec-fixtures land here, and fuzzing checks that everything dag-json can express round-trips.
- **`ClaimStore`** keeps claims as rows: a tag is a row, not a blob. It admits `Group`, `Keep` and `Tomb` claims, exactly canonical (`claim::Claim::parse`): the `claim` discriminant, a non-empty `target` set sorted by CID bytes, `into` for a group, nothing else. Every claim is a row in `claims`, with its type in `kind`, and its targets are rows in one `claim_targets` table shared by every type, so "which claims are about this block" is one lookup whatever the type; a type keeps only what's particular to it in a table of its own (`group_claims` for `into`; a tomb has nothing but targets). A dissolved claim is rows with no multihash, found by what it says; a precipitated one is rows under its multihash. Claims with the same `into` combine their targets, so tagging is a union over rows, and the `tags (target, tag, name)` view names simple tags, which are raw identity CIDs of their names: the same CID `ipfs add --inline --raw-leaves` makes of a name. A tomb deletes the dissolved claims it targets at once and keeps them from being put again; a precipitated claim it targets stays a block until it's collected, but stops counting as a tag. Its rows are a `RefIndex`, so a claim is a backref of what it tags and of the tag, and a tomb of what it buries.
- **`RawStore`** takes anything else as bytes.
- **Backreferences** span every store without storing a link twice. A store which keeps its own link rows says so (`Store::refs`); for blocks in any other store, the router reads their links by codec as they're put and keeps them in `refs`, under every codec a block is put with, since that's what says where its links are. The `Catalog`'s `RefIndex` is the union, and the `links (source, target)` view is the same in SQL. Reindexing rebuilds `refs`, reading only blocks with a codec that can link, so offset blocks whose files are gone aren't needed. `hk refs <cid>` lists a block's links as `ipfs refs` does, and `hk refs --back <cid>` every block linking to it, under each CID it was put with.

Remaining representations from the original prototype:


"Small blocks" (inlining small blobs into the database instead of separate files) turned out to be placement order rather than its own kind: the shard store declines anything at or under its threshold, which falls through to the raw store.

The original database sketch, still roughly the plan, with `multihashes` now interning identities for all of them: `blocks` (multihash, storage kind, cached current attribute state), `attrs` (an EAV table for the metadata system, each entry with its own CID from its dag-cbor form, plus a timestamp for ordering), `users` (public keys to identities), `refs` (backreferences), `stores` (connected blockstores) and `locs` (which blocks live in which stores).

Ideas:

- *Routing store* (now the `Catalog`): a composite which dispatches each put to the most specialized store that admits it, falling back to a generic one, and reads through the `blocks` index to whichever store holds a block. Specialized stores then become an optimization you can add or remove, migrating blocks between representations without changing their identity.
- *Offsets are only ever known, never searched for.* The offset store doesn't scan files for blocks; it learns offsets when they're known. On import the importer knows exactly which byte range each leaf came from, which `put(&Block)` can't express, so puts carry a small closed provenance (`Unknown`, or `FileRange { path, offset }`) that other stores ignore. The provenance is trusted, since within one executable the importer has just read those bytes, and the router re-hashes everything it serves regardless. In-place import edges towards the anchor-mounted host filesystem idea in [open questions](#open-questions).
- *Migrating into the offset store* needs no scanning either: a UnixFS file node's blocksizes give every leaf's offset, so given a path claimed to hold that file, check its size, hash each range, and move the leaves that match. It needs a way to remove blocks from the store they're leaving, which no store has yet. Until then, `hk add --nocopy` of something already copied leaves its blocks where they are.
- *Edges of dissolution.* The same claim under an identity CID and a sha2-256 one is two claims, which a tomb for one doesn't retract; `Same` would join them. A tomb interns the multihash of what it targets, which for a dissolved claim is the claim's bytes again; tombs are rare enough not to mind. Dissolved claims aren't in the `links` view, which joins on multihash ids they don't have (`tags` and `RefIndex` cover them), and nothing yet carries them between repos, since no DAG reaches them: transport will need claims about a block exported alongside it.
- *Two names for one file.* A kept file's whole-file multihash and its UnixFS root name the same bytes, which `shard_roots` records, and is what lets a kept file's ranges be rebuilt from its roots' blocksizes if the index is lost. It's known locally, whatever's said, so ranges never hang on a claim that may stop counting; the catalog says it as well, a `Same` claim through `unixfs`, for anyone. The whole-file CID (raw, sha2-256) is how DASL and ATproto name a blob, so this bridges them to UnixFS: a file fetched by its whole CID needn't come from a server that has it whole, since any layout of it, verified block by block, can be checked against it, and two incompatible layouts of one file meet at it, a lowest common denominator. It isn't a block, since a `get` returning one 4 GiB `Vec` serves nobody, but it's read as a stream through a layout said to be the same: `hk cat` of a whole CID checks what it writes against it. A member asked for it as a block sends what says so instead, so any device of the account can read a file by its whole CID, from whichever members hold a layout.
- *Kept files outlive failed imports.* A kept file is moved into place when its own file finishes, inside the import's transaction but not part of it, so a later failure can leave a kept file nothing refers to; re-adding reuses it, and collection should sweep the rest. Its ranges are pending in a connection-local table until it's settled, so a crash forgets them along with the transaction. Stdin has no path to fingerprint or settle under, so it's copied block by block, its large leaves landing in the shards one by one.
- *Shape metadata*: a cached classification of each block (UnixFS file leaf, HAMT shard, claim…) recomputable from its bytes, to find candidates for a new specialized store without parsing everything. IPLD codecs have no magic numbers; the CID's codec is the out-of-band equivalent, and already narrows what each store considers.
- *Verify on read*: blocks from untrusted stores or peers are re-hashed (`Block::verify`); trusted local stores can skip it.

### Data model and codecs

Every codec round-trips through one canonical IPLD data model (`model::Ipld`: null, bool, integer, float, string, bytes, list, map, link). The serde layer (`src/serde/`) reduces each codec to a small `Encoder`/`Decoder` trait pair, so dag-cbor and dag-json are a few hundred lines each and any `Serialize` type can be encoded directly. CIDs pass through serde as a newtype named `$__private__serde__identifier__for__cid`, the same convention as the ecosystem's `cid` crate.

Design decisions:

- **Hand-rolled codecs**, mainly for canonicity reporting (see [blockstores](#physical-blockstores)), plus control over determinism and digest types. The ecosystem implementations are used only as test oracles (dev-dependencies), so `ipld-core` and `Multihash<usize>` never reach the runtime.
- **Strict decoding with canonicity.** Invalid input (duplicate keys, NaN, indefinite lengths, malformed CIDs) is an error; valid but non-canonical input (unsorted keys, short floats, padded integers, whitespace) decodes and is reported as non-canonical.
- **Nesting is limited to 256 levels** (`serde::MAX_DEPTH`). Decoding recurses, so without a limit a kilobyte of nested lists overflows the stack. The limit applies to ignored values too.
- **Integers are i128** in the data model so dag-cbor's full range, -2^64 to 2^64 - 1, survives.
- **dag-json** follows the spec where implementations disagree: integral floats keep a `.0`, big integers stay integers, and only `{"/": string}` and `{"/": {"bytes": string}}` under a leading `/` key are reserved; `{"/": null}` is an ordinary map. Floats otherwise print like JavaScript's `Number#toString`, matching the fixtures.
- **dag-pb** has its own strict codec (`pb.rs`) for its PBNode/PBLink framing, with UnixFS layered on top (`unixfs.rs`). It's not in the data model yet: the plan is for dag-pb to convert to and from `Ipld`, with UnixFS eventually treated as an ADL the way go-unixfsnode does, rather than baking UnixFS into the codec.
- **Import layouts are pluggable**: file layouts (balanced; later perhaps content-defined, below) and directory layouts (basic, HAMT, dynamic) are strategy traits.
  - *A content-defined layout is likelier worth it than trickle.* Trickle helps appending and streaming a file's start, at the cost of seeking and of matching Kubo's default CIDs. Fixed chunks fail on inserts: everything after one shifts, so no leaf after it is shared with the version before. Choosing chunk boundaries by a rolling hash of the content (content-defined chunking) brings them back into line after an edit, so an insert anywhere costs the chunks it touches. Kubo's `buzhash` and `rabin` chunkers do this under a balanced tree, so its CIDs can still be matched. Rabin's polynomial fingerprint does several operations a byte against gear or buzhash's shift-and-add (FastCDC, with normalised chunking narrowing the spread of sizes), for no better boundaries; neither costs much next to sha2-256 over the same bytes. Interior nodes can be content-defined too, a boundary wherever a child's CID hashes low enough (a prolly tree, as Dolt's, or bup's hashsplit), so an edit rewrites only O(log n) nodes rather than the rest of each level. With 1024 links a node interiors are ~46 KB per GiB, so for files that matters little; it's for small-leaved trees, such as a rope of lines, or big maps and lists. Layouts are best tied to [`Same`](#linking-claims): leaves of any layout of a kept file are ranges of the one blob, so every layout costs only its interior nodes.

### Linking: claims

Under strict IPLD semantics, blocks are related to each other by directed CID links. In Holokeep, this is augmented by backreferences within the local repository, which hoist mutability into indexes so that "what refers to this?" is a valid query. This is the core of the Nayuki-style tagging system and what I believe can take IPFS from a dead archive to a living local ecosystem.

**Claims** are sidecar blocks representing information about their targets not necessarily present in the content itself, such as metadata or derived information like headers. Unlike ordinary blocks they do not typically have a CID. The process of having a CID assigned to a claim is called **precipitation**; this is necessary for transport and whenever another block (such as another claim) needs to refer to it. The opposite, a block being indexed without its CID, is **dissolution**.

The point is to keep claims ultra-lightweight and very numerous: compact rows in a table, for thousands or millions of them. Their hashes would often be bigger than the claims themselves, so they're elided except during transport, when the claim is manifested; a tiny claim can also use the `identity` hash function. Precipitation only works if a dissolved claim always manifests to the same bytes, which is exactly what the canonical dag-cbor encoder guarantees.

```ipldsch
type iso8601 string

# Mark a block as collectable.
type Tomb struct {
  target [Link]
  when optional iso8601 # When a tombstone was added to determine collection priority
}
# Targets belong to the given group.
type Group struct {
  target [Link]
  into Link # id multicodec represents a simple tag
  n optional Int # which time, since a tomb is forever
}
# Targets are the same, read through the lens `as`: none for each codec's
# data model, or an ADL, such as `unixfs`.
type Same struct {
  target [Link]
  as optional String
}
# Targets, and what they link to, are anyone's to have: given to whoever
# asks by CID ("serve"), and the targets announced too ("announce").
# `n` counts which time, since a tomb is forever.
type Public struct {
  target [Link]
  mode String
  n optional Int
}
# The device whose key is among the targets goes by `name`: a label for
# people, never what anything's let in by. The targets are the key and
# its certificates, so it goes where they do, to every member. The name
# with the greatest `n` that counts is the one it goes by.
type Name struct {
  target [Link]
  name String
  n optional Int
}
type AttrValue union {
  | String string
  | Bytes bytes
  | Int int
  | Link link
} representation kinded
# What's said of the targets by name, as an extended attribute; with no
# value, nothing any more. `at` is when it was first said, if anyone did.
type Attr struct {
  target [Link]
  name String
  value optional AttrValue
  at optional Int
  prev [&Attr] (implicit "[]")
}
# The targets were made from these, all together, by `by` if it says. It
# keeps none of them. `n` counts which time, since a tomb is forever.
type Derive struct {
  target [Link]
  from [Link]
  by optional String
  n optional Int
}
type Claim union {
  | Tomb "tomb"
  | Group "group"
  | Same "same"
  | Public "public"
  | Name "name"
  | Attr "attr"
  | Derive "derive"
} representation inline {
  discriminantKey "claim"
}
```

For all claim types, `target` represents an unordered set. This is translated into IPLD by ordering the array lexicographically by CID bytes. Each claim type has CRDT semantics when claims coexist within a repo; `Tomb`, `Group` and `Same` combine their `target`s.

A claim is the unit of assertion, so it's retracted whole: a tomb can't take one target out of a `Group` of fifty, and a signed claim couldn't be edited anyway. So claims are made one relationship at a time, and a multi-target claim is a batch, equivalent to the single claims it unions. Retracting one relationship from a batch is a tomb for the batch and a single claim for each of the others.

Small objects can just be themselves. **A claim dissolves only if it has one target and fits in an `identity` CID** (128 bytes, per IPIP-0512): then its CID is its own bytes, it needs no hash, and anyone (a UI, a peer) can name it, since the name is the content, while a store keeps it as rows found by what they say. A single-target tag of `music` is 80 bytes, and a tomb for it, which holds the whole claim, 109. So tags dissolve with names up to about 70 bytes, and their tombs with names up to about 24; past that a tomb is precipitated, which is correct, only less compact. Anything bigger is precipitated, an ordinary sha2-256 block, and collected like any other.

What claims are for:

- **Tags** (`Group`): primarily search and discovery. A simple tag is a name (an `identity` CID), or a link to a complex tag such as a globally recognized anchor with extensible metadata.
- **Attributes** (`Attr`): When was this photo taken? What year is this album? Who is pictured? Who did I get this from? How many times have I viewed it? `prev` links form an attribute's history.
- **Anchors**: compare Perkeep's permanodes. Empty identities, as small as an identity CID of a UUID, whose state is attached by the claims which reference them; the core of mutability, a stable identity decoupled from content. Anything mutable-shaped hangs off one: a file imported in place, a mounted service, bookkeeping.
- **Lost blocks** (`Lost`): "as of this time, this couldn't be found". We can't know that nothing has a copy somewhere, or won't make the same bytes again, so it's a dated report and not a verdict, and the block turning up simply ends it. It's why reads stop asking the mesh every time, why what's under it can be kept without it, and it's a list of what to look for, which a member holding one takes as its cue to copy it back.
- **Signed claims**: trustful state claims such as "this is a snapshot of this URI at this time" (an import claim) or anchor mutations. Every claim is signed, so far, as below.

**Who may say so.** A user is a root key, and its devices are the nodes it has certified. A `device` claim names a node's key; signed by the root, it's a certificate, and a tomb of it signed by the root revokes it. The root signs nothing else, and is kept on no machine: it's sealed with the user's passphrase (argon2id, then XChaCha20-Poly1305, bound to the key's name) as a block the mesh keeps like any other, and opened on whichever node invites or revokes, then forgotten. Whoever holds the passphrase is the user; a stolen device holds no more of the root than anyone, so revoking it means something, and no one machine leaving takes the user with it. A repo has no user until it makes a mesh: its first `hk node invite` makes the root, which certifies it and the joiner. Until then it takes claims at its word, and its node signs them all the same, so they count once the user certifies it. Joining a mesh, or merging two, is certifying devices: what each signed before counts as soon as it's certified, and nothing is signed again. Devices sign everything else with their node keys, so a node's peer ID is its device's name. A signature is itself a claim, `{claim: "sign", target: [claims], by, at, prev, sig}`, about the claims it signs, rather than a field inside them: equal claims stay equal blocks whoever makes them, a keep from two devices is one keep with two signatures, and small claims still dissolve, which an inline 64-byte signature would rule out. What a batch says is signed once, when it commits, so a sign costs a claim per batch rather than per claim. A device's signs are a chain, each naming the one before it as `prev`, taken under the database's write lock so a node's own writers can't fork it. An honest key has one chain, so a fork (`hk device list` says `forked`) is a copy of the key at work. Once a repo has a user, a claim counts only when a key the user authorized signs it, and a tomb only retracts when it counts; what's unsigned, or signed by a stranger, is kept as data but says nothing, which is what a claim arriving from another user's mesh or a CAR should do. A claim travels with the claims about it, signatures and tombs included, however deep. Revoking a device stops everything it signed from counting, then signs again, with the revoking node's key, what it alone had signed in a sign the user names (`hk device log` lists them) or any before it in its chain. Nothing made later can be among those, whatever time it says, so a thief can't backdate: what the device said before it was lost stands, and nothing after does. A time is taken as the chain's last sign by then, but only while the chain doesn't fork, since once it does a time is a thief's word. What's lost is what the device signed honestly that the revoking node hadn't heard of yet. **The host's users.** One repo can keep things for several of the host's users, each as an *account*, by uid: a device key the repo signs with for it, and its user's root key once it's in a mesh, until which its device key is its user. The owner's account signs with the node's key. A catalog acts for one account at a time: what it says is signed with that account's key, and what it sees, tags, keeps, anchors, devices, is what counts for that account's user, by an `acting_user()` SQL function the views read. Collecting sees what counts for anyone, so no account's keeps are collected out from under it, and one user's tombs retract nothing of another's. Blocks aren't anyone's either: each account has its own repo, the blocks it put here (added, fetched, or had from its mesh) within the grace period, and whatever a keep that counts for its user reaches. Anything else is another account's, and as good as not here to this one: it can't read it, its mesh can't fetch it, it isn't advertised, audited or noticed, and a member asking about it hears nothing of it, so knowing a CID isn't being able to read it, as on Amino a block isn't had for its CID unless someone provides it. The bits are shared, and kept while any account has them, so a block that's garbage to one account and kept by another just leaves the first's view; copies one mesh can spare are only let go of if no other account has the block. What another account said here, signed only by its keys, is withheld from this one's mesh the same way. `hk node run --shared` lets the host's other users connect to the daemon's socket, which knows who's asking by `SO_PEERCRED`: the owner, and root, may ask anything, and anyone else may fetch, and keep and tag as their own account (`hk keep`, `hk tag`, `hk whoami`, and `hk add`, `cat` and `get`, which pass it blocks their own `hk` imports and reads, do this when the repo isn't theirs), the repo making each account a key of its own in `accounts/`. Privacy is a different boundary: a private mesh is one user's devices, while friends who hold (possibly encrypted) blocks for you are a separate, protected mesh, which some nodes are in as well, and which never sees these claims.
- **Derivations** (`Derive`): "this PDF was made from this Markdown", "this file is this ZIP's member". Claims, tags and indexes may all be special cases of a derivation graph.
- **Views**: instead of magic numbers or mime xattrs, files can have view objects linking to them that hint which content types are valid. Using ADLs could make opaque blobs traversable.
- **Equivalence** (`Same`): "X is Y, read so". A codec says how to decode a block, not what it means, so a `Same` names a *lens*: each codec's data model (one value in dag-cbor or dag-json, a block by two hash functions), or an ADL's reading (`unixfs`: a file however it's chunked, laid out or hashed, beside its whole multihash; a directory basic or a HAMT). An ADL is a function, so equal under any function is `Same` through it as a lens, and `Derive` is a `Same` with a lens on one side. It's checkable by reading both, so it's checked before it's said, and it's an equivalence, so claims of a lens join. Similarity (a lossy copy, a scaled one) isn't transitive, so isn't `Same`: renditions of one work are a `Group`. Preference among members is the reader's policy, not a field, so claims still merge by union.
- **Administration** (`Tomb`): tombstones, and see the keep and pin claims in [open questions](#open-questions).

### Retention

Blocks are reference-counted. Because a DAG is acyclic by construction, reference-counting garbage collection is complete. The `refcount` of a block is the number of *non-claim* blocks in the local repo which refer to it. A block may have a refcount *after* it is collected, which indicates that there are still dangling references to it; this allows old or unwanted data to be collected even if references would otherwise keep it alive. Garbage collection is best conceived as purging the *cache* of a platonic, immutable object, not deleting an object from the universe. Thus a repo might have a nonzero refcount for an unknown block which a peer is able to provide.

Blocks are collectable if they are referenced by a tombstone or their refcount is 0. Claims are collectable if they are referenced by a tombstone or if all of their *targets* are collected and have a refcount of 0. Blocks are never garbage collected except under these conditions. Claim targets keep both the claim and target alive by design.

A tombstone outlives its target's local refcount: a tomb's target is usually a claim nothing else refers to, so by the rule above the tomb would be collectable the moment its target is, and the next sync with a peer still holding the target would bring it straight back. So a tomb is only collectable once anti-entropy acknowledges that no peer in the mesh still holds its target. A node that never acknowledges (one kept offline) holds tombs forever; evicting it from the mesh releases them. If it returns after its tombs are gone, the deleted blocks come back with it, so a tomb can carry a keep to make it permanent; such a keep marks the tomb itself rather than pointing at content, so it isn't counted as a reference.

Collection is a lazy trickle with a hard boundary on what is collectable, and always local. Objects with refcount 0 are collected first, then tombstones ordered by `when`, then tombstone targets with no `when`. This is done iteratively so refcounts are recalculated and newly collectable items join the work queue; as blocks are collected their links become eligible in turn, until the whole subgraph has had the opportunity to be collected. When a node runs low on space, it raises the collection rate in proportion to usage.

Collection is also too slow for some things. A *purge* removes a block now, for infohazards (leaked secrets, abuse material, anything legally or personally dangerous to hold) that shouldn't wait for the trickle. It's complicated by user profiles and tiered permissions: who may purge a block several users refer to, whether a purge propagates to replicas and peers or only cleans the local cache, and what's left behind so it isn't simply fetched back (a tombstone naming the multihash is itself a pointer to the hazard). Kept files and in-place ranges make it concrete too: a purge has to remove every representation, including whole files whose other leaves are still wanted. And a SQLite volume's generation row for a departed block refers to its multihash, so readers see it leave; a purge has to drop that once it's been seen, or the multihash stays.

Audit/repair and trickle GC are the same homeostasis with opposite signs, akin to soup convecting, weighed against the bandwidth they cost.

### Replication and transport

- **Private**: Nodes join a private DHT to stochastically replicate files. These are assumed to be owned by the same entity and are fully permissioned and trusted. Replication is aware of blockstores, which are identified by private-DHT-local UUIDs because nodes are not assumed to own their stores outright. This allows, eg, multiple nodes sharing access to cloud storage without double-counting replicas.
- **Protected**: Private DHTs can connect at the periphery to semi-trusted nodes (eg owned by friends) which are trusted to provide and maintain access control for encrypted blocks, for mutual replication. Negotiating who provides what is out of scope, but this could also serve paid nodes. The protected tier is a commons, mutual aid: sharing as infrastructure instead of sharing through a platform. Its accounting should be legible enough for trust, but not so financialized it becomes a market.
- **Public**: The Amino DHT, for public block access. Imported blocks are private by default; a `Public` claim makes its targets and all they link to anyone's to have, in `serve` mode given to whoever asks by CID, or in `announce` mode the targets announced too (roots only, as Kubo's `roots` strategy). A target may be an anchor, public as it is now, with what it mounts, or a group such as a tag, public as its members are now: a public folder is an anchor, as Kubo's `mfs` strategy announces its MFS root. A catalog keeps what's public by *unit*, each public target, anchor and group apart: a unit's reach is what it links to, here or not, short of other units, which are its edges (`public_units`, `public_reach`, `public_edges`). It's kept up as blocks arrive, and when an anchor changes or a group's members do, only that unit's walked again, so publishing a whole soup of mounted anchors and editing one costs that one's tree. Whether a block's public is a lookup and a walk up the few units: an upward walk through every link on every request, as guests get, would let anyone make a node visit every parent of a widely shared block, and announcing needs the list anyway. A tomb of a public claim takes it back without touching the tables, since units count only through claims that do. A private block is answered as missing, alike in what's said and how soon. Bitswap doesn't hold blocks for anyone: a node only gets what it asks for, and its ledger is only for fairness. So what's fetched from Amino is served back to whoever asks for it, since whoever wanted it once may again, but never announced, since provider records are kept by indexers long after they lapse; what's fetched to be kept to oneself isn't served either. Amino is a swarm of its own (`hk node run --amino`), with a key of its own (`amino.key`), so nothing there links to the mesh, and no private network, so its peers reach only its DHT and Bitswap.

Nodes within a mesh use anti-entropy to maintain a well-replicated set of blocks, mediated by set reconciliation. When a new node joins, all peers share lists of multihashes they believe are under-replicated; each node aggregates these and responds with a Bloom filter of every block it hosts.

**Nodes exchange what's needed, not their indexes.** Catching up (`catch_up`, generations) belongs to shared volumes, where two catalogs index the same storage and each must notice what the other wrote. Between nodes there are no unindexed blocks, only blocks elsewhere, and mirroring every node's placement into every catalog would cost every machine for nothing it needs. Each exchange has its own trigger:

- *Durability*: a node audits what it holds as a trickle (below; `hk node run --copies`, 2 by default, or every block at once with `hk node audit`), and advertises (`/holokeep/adverts/1.0.0`) the blocks it believes would take fewer failures than that to lose, by its volumes' risks and the copies it has sighted elsewhere. Every member answers with the copies it holds of those, by volume label and risks, which corrects the belief (labels keep a volume two nodes share from counting twice, and each volume's implicit risk is its label, so it means the same volume everywhere), and with an *offer*: what its own volume risks, and its free space. If a block's still short, a target is chosen by rendezvous hashing over the block and the members whose copy would raise its tolerance most, weighted by free space, and it's sent there (`/holokeep/push/1.0.0`), again until it's enough or no one can raise it. The same hashing, unweighted, over the holders picks which one does this: a holder advertises only what it's responsible for among the holders it knows of, and passes over a block once it learns of a holder ranked higher, so holders auditing at once still send each block once. Every node computes the same answer without coordinating, so there's no herd and no block left unreplicated or replicated twice; a target which doesn't keep what it's sent (full, or a friend, later) is passed over for the next. Every member answering suits a small mesh; gossip is for when it isn't fully connected.
- *Access*: a reader wants what it doesn't hold (`/holokeep/blocks/1.0.0`). A fetch walks a DAG from its root, reading what's here for its links (a raw block has none, so it's only looked for) and wanting what isn't, in batches. Each multihash is asked of one connected member at a time, the nearest first by the round trip measured to it, counting what it's already been asked for, so a big DAG's load is spread as they're near (unit test `the_nearest_is_asked_first_and_the_rest_by_how_near`), and a member without it passes it to the next; an answer carries each block under the CID it was put with, so its codec comes along, and keeps to a few megabytes, leaving the rest to be asked again. Every block is verified before it's kept, and what's fetched is kept, as a cached copy. `hk dag fetch` fetches a DAG, and `hk cat`, `get` and `dag export` fetch first whenever the node's running; a fetch can also be of just some blocks, not what they link to, which is how `hk mount` gets only what's read. Asking members in turn suits a small mesh; Kademlia provider records are for when it isn't.
- *Backrefs*: structure (UnixFS nodes, IPLD, claims, dissolved ones included) is noticed to members with the multihashes it links to (`/holokeep/notices/1.0.0`), and a member wants what it doesn't have and links to something it holds, or to something else it wants of the same notice, which is pushed as copies are (a signature is noticed by the claims it signs, not its key or its chain, which would draw every signature to any member holding one, and an identity block only counts as held if it's a dissolved claim held here); that's how a node makes its best effort to know every backref to what it holds, tags included. Structure arriving in the catalog, written here or sent from elsewhere, is noticed to each member from a cursor of its own over the generations the catalog's database already stamps, moved on only once the member answers, so one that was away hears of what it missed when it's back and a new one hears of everything; and a block sent to a member, as a copy, fetched, or wanted of a notice, takes the structure linking to it along, so a claim noticed before what it's about arrives once that does. It's one hop: what links to what a member holds, not what links to that.

Beliefs about other nodes' copies, *sightings*, are kept apart from `blocks`, which stays authoritative for the node's own volumes: only for blocks the node holds, expiring by its own clock after `ttl` (a week unless set), unless the peer's stayed connected since, since a member says what it lets go of (below), so while it's connected nothing it held has gone unsaid; expiry is for what disconnections hide. A sighting past half its time is due: the block's advertised even if it has copies enough, and the answers sight them again, on both sides, since a holder answering an advert sights the advertiser's copies too; one that expires anyway, or whose member is forgotten, makes the block *suspect*, held in the database till the next tick audits it, which brings an advertisement, which brings a "have" or a new copy. Audit and repair are the same loop. A copy pushed or fetched comes with the sender's copies, so the receiver needn't ask.

**Auditing and trimming are one trickle**, a homeostat rather than a schedule. Each tick audits the blocks which have arrived since the last, so what's added finds copies within seconds, what's suspect, as a copy elsewhere stopped counting (a member let go of it, was forgotten, or has been away past the sighting's time), a page at a time, and the next page of a walk through everything here from the least used up, sized so that while calm every block comes up once in a sighting's life (a week by default), as a check on what no event says, such as a copy lost by a member that stayed connected without its saying. That page is weighed both ways: audited for a copy more, and trimmed for one fewer when a trim is due, a whole batch then, with what a member newly took a copy of first, a trim being due again by the share of what the last let go of (at most 30 s). Where the walk is survives a restart. The pace answers to what's found: a tick which makes copies, or leaves arrivals or suspects for the next, halves the interval, down to 2 seconds, since more may be needed; a calm one stretches it by a quarter, up to a minute; a member coming or going, or something added, snaps it back to alert. What no member can raise doesn't count, or it would keep the node hurrying for nothing; each interval is jittered by a fifth so nodes don't fall into step. So the mesh carries a constant low murmur of adverts rather than bursts, rising where something needs doing and settling when it's done. `hk node status` shows the pace.

**Copies as a balance.** How many copies a block has isn't a count to keep but a balance: space costs a node the odds of the volume a copy's on being full, `p / (1 − p)`, of its stated capacity (`[volume.<name>] capacity`, `default` the repo's own database and shards, a size or a share of the room on its filesystem as `"50%"`, which a new repo's config states; volumes on one filesystem share one fill, and a new leaf goes where space costs least); and a block's `k`-th copy is worth `q^(k − n)`, `n` its copies (`--copies`) and `q` the chance of a copy being lost (`--copy-loss`, 0.1), counted twice, by the volumes holding it and the nodes that can reach it, a copy worth half what it adds to each. A copy's sent to a member while it's worth what space would cost that member with it, chosen by rendezvous hashing weighted by `1 / cost`, and let go of once it's worth less than its space costs here, both judged with the block counted as stored, so nothing flaps at the margin with nothing to set. So `n` is what a block settles at while members are half full: more where space is spare, fewer where it's short, and never fewer than one. This collects surplus, not garbage: nothing leaves the mesh, only copies here, and only leaves in the repo's own stores (structure stays, being small and what's queried, and so do leaves which are ranges of files imported in place, which are the user's). A kept file, the whole file `hk add` keeps so its leaves are contiguous, exists for the file it was imported as, so once any of its leaves goes the file has too: the kept file goes, and what's left of it, leaves other DAGs share, becomes blocks of their own first. Leaves let go of together move nothing, so a file that's spare everywhere goes whole. A leaf is a candidate when its copies elsewhere, as sighted, would still be enough; sightings may be wrong, so before letting go the node asks every connected member what it holds of the candidates *now* (`/holokeep/trim/1.0.0`), and only what's still worth less by the answers goes. Two nodes meaning to let go of the same block at once can't both: a member about to let go of a block refuses an intent for it unless the asker ranks below it by the holders' rendezvous hashing, and then gives way, so the lowest-ranked goes first. What's let go of is told to every member (`/holokeep/dropped/1.0.0`), which forget their sightings of it and audit it soon if they hold it. What a member it's worth more to will take is handed to it first, so blocks move from fuller members to emptier ones whole, last copies included. `hk node trim` lets go of whatever can go now, of everything, handing nothing off. A leaf read here for the node's own ends, through a mount, `hk cat` or the gateway, is worth what it saves fetching it besides its durability: the uses of it, each fading over the `ttl`, kept in the catalog's `uses` table and gone with the leaf's last copy here. So what's used here is kept as a cache however well it's replicated, till space costs more: one read weekly till the node's half full, daily till it's seven eighths full.

**A capacity, and handing off.** A node can also be given the most it means to keep (`hk node run --capacity`, or `capacity` in the config, once called `target`): how full it is is what's stored over that, which is what space costs it, so a laptop with a small disk needn't fill it keeping up with a server. Under pressure, copies that aren't surplus are *handed off*: a grant says where its member would keep a block and how much room it has, a needed copy here is pushed to the member whose copy makes up for it, and it goes once that member says it kept it. A copy goes only if what's left takes as many failures to lose as with it, so a block short of copies may move but never gets shorter, and a last copy no member has room for stays.

**Collecting garbage, with a grace period.** Unless `hk node run --no-collect`, a node lets go of what nothing keeps, checking a sample a minute. Collection is incremental and top down: a block is condemned when nothing here references it, meaning no structure links to it, no keep that counts targets it, and no anchor standing is or was it, unless that's been forgotten with `hk anchor forget`: an anchor is a keep in itself, standing till `hk anchor rm` tombs its sets, whatever names it, so nothing needs to be under the root to be held. Tags don't keep what they tag, a tomb's link to what it retracts is the opposite of a reference, and a claim is collected once it has nothing left to say: it's retracted, or nothing it's about is left (an anchor's sets once tombed; `device`, `name` and `grant` claims never). Not having heard of a reference isn't there being none, so the node asks every member whether a keep or anchor it knows of holds what's condemned (`/holokeep/condemn/1.0.0`); a member that keeps it pardons it, as does a reference arriving here. A condemned block goes only once it's been condemned a week, every member has said since that it keeps none of it, and nothing here references it still. What it linked to may then have nothing referencing it, and is condemned as of when it was, so it's due as soon as members have answered: a DAG goes a level per round of answers, a week after its root was condemned, however deep. Blocks condemned together are a batch, answered for once by each member. So what stops being kept stays for at least a week, unlike `rm`, and a member that's away holds collection up until it's back, or is no longer a member. A keep added elsewhere after its member said it kept nothing races collection, but a keep is only added by a node holding all of what it keeps, so that copy survives and is replicated again. Condemned blocks aren't audited, and don't count as held to a member trimming, so nothing's trimmed on the strength of copies about to be collected. Keeping again what was let go of is a new keep, the next time (`n`), since a tomb is forever. `hk node collect` condemns everything nothing references now and lets go of what's due.

**Joining**, so far: every node of a repository shares a *swarm key*, a libp2p private-network key (Kubo's `swarm.key` format), which encrypts a connection before anything else is said, so a machine without it can't speak to the mesh. That works over TCP; over QUIC, which members listen for on the same port, each end proves it has the key on the first stream, the one dialling first, so a stranger who dials learns the node's peer ID and nothing else. Each node also keeps the members it lets in, so one can be shut out without changing the key, and members tell each other of the members they know whenever they connect, so a machine invited by one is let in by all. A machine joins with a ticket from a member: `hk node id` on it, `hk node invite <id>` on the member, `hk node join <ticket>` back on it. The keys are files beside the catalog (`node.key`, `swarm.key`), not rows in it, since its database is a volume another node may open. mDNS finds members on the LAN; identify tells each where the others listen; Kademlia, under `/holokeep/kad/1.0.0` so it's no part of Amino, will find them as they move. Members that can't reach each other, behind NATs on different networks, connect through a member that relays (`relay = true`), such as a server with a public address: each member keeps a reservation on every relay it's connected to, and a member not reached otherwise is dialled through them too, over pnet and noise end to end, so the relay sees how much passes and nothing of what. Connected so, they try to punch through to each other (DCUtR, over TCP or QUIC) and keep dialling directly, dropping the circuit once they're connected directly; nothing is routed at the IP layer, so only the mesh's traffic between those members goes through the relay, and only while it must. A relay can't say where it is to members it can't reach, so `hk node reach <peer> <multiaddr>` on any member says it for it, and rosters carry it to the rest; addresses may name hosts (`/dns4/`). `hk node run` owns the mesh on one thread, the catalog's database with it; other commands open the repo as ever, and ask the daemon over a Unix socket for what needs the mesh. Being let in is the swarm key and the list; what a node may say is its certificate, below.

**Several meshes.** A node may be in several meshes, each a swarm of its own under its own key, with its own members and its own daemon (`hk node ... --mesh <name>`), for one of the host's accounts. The main mesh is the owner's, and keeps its files where they always were; another keeps its swarm key and socket in `meshes/<name>/`, and is for whichever account joined it (`--account <uid>`). A mesh's daemon acts for its account, so it hears of, holds and serves that account's repo and nothing else: a node in alice's mesh and bob's tells neither of the other, though the bits of a block both have are kept once. An account has one user, so a node joins another user's mesh as another account, certified by that user as a device under the account's own key (`hk node id --account <uid>`, then `hk node invite <peer> --device <id>`). The files imported in place are watched by the main mesh's daemon alone. Collecting asks the members of every mesh, since what's here may be kept in any of them, and waits for them all.

**Users sharing a mesh.** A mesh's trust boundary is its machines, which hold plaintext, so users who trust the same machines needn't each have a mesh: the main mesh's one daemon serves the owner's account and any other joined to it (`hk node invite <peer> --account <uid>`, which makes that account a user if it isn't one, or `hk node join <ticket> --account <uid>`), whether a host user's or an unused uid for a user with no login there. On connecting, machines tell each other which users they host (`/holokeep/hosts/1.0.0`): for each, the device key the machine acts for the user with and its signature over the machine's peer ID, which another machine believes only of users it serves too, and only if the user certified that key and hasn't revoked it. Every request about blocks then names whose blocks it's about, and is answered as the account for that user, only to a machine hosting them; audits, trims and fetches run per user, among the machines hosting them. So a laptop of one user never hears of another's blocks, a server hosting both holds both, and a stolen machine can't claim a user whose device key it hasn't got. Machines of older builds don't say what they host, and are taken to host the user the answering daemon's own account is for, as when a mesh was one user's. See the wiki's Sharing page for where this goes next: roles, and users sharing anchors.

**Grants: who's in a mesh.** Inside a mesh's trust boundary, access is policy the machines enforce, modelled on SQL's grants, kept as a history of `grant` claims rather than a table: each names the grants its signer had seen as `prev`, as an anchor's sets do, so taking away has a place in the history where a tomb wouldn't. The main mesh's first invite makes its first grant, signed by the owner's root key, giving them `/`, which names the mesh; after that a machine is one given `/mesh/machine`, a user one given `/mesh/user`, `/mesh/grant` lets one give what one holds, and an operator holds `/mesh` (commands are paths, as UCAN names them, a shorter covering the longer under it). Every machine works the same answer out of the same grants, whatever order they arrived in: a grant counts if its signer held what it needed in the state its `prev` names; taking away undoes what the one taken from did concurrently, so a stale or stolen device can't act in the window before it hears, and of two operators taking each other's away at once, the senior keeps theirs, as `@localfirst/auth` resolves it; taking away wins over giving concurrently; and what's given goes with the giver's power to give it. Machines share grants as they connect (`/holokeep/grants/1.0.0`), and each lets in, lists and dials only the machines its grants say are in, so a user's stolen device can't admit a machine that would hold everyone's plaintext, and a machine taken out (`hk node grant rm <peer> /mesh/machine`) is shut out by every machine as the grant reaches it. `hk node grant add/rm/ls`; `hk node grant init` for a mesh made before there were grants. UCAN tokens fit at the edge, for clients outside the boundary, not inside it, where revocation needs a place in a history and every machine checks every claim.

**Grants on anchors: sharing a view.** A user lets another read or write an anchor of theirs, or pass that on (`hk anchor share <anchor> <who> read write`), and what's granted isn't a permission on the anchor everywhere but on the owner's view of it: "I'll take your sets on this as mine". Grants on an anchor are worked out for each user who signed one, as owner, by the same rules as the mesh's, so passing it on, taking it away and what's undone concurrently work alike, and the mesh's operators hold nothing on anyone's view. A view is an anchor of its own, `{"anchor": <nonce>, "of": <user>}` (`hk anchor view`), which a reader shows and mounts like any other, read-only unless they may write it, with mount points inside it to the owner's views too; a writer's set says whose view it's for, in `for`, and counts there, so the owner and every writer see one history, merged and in conflict as one user's devices' are, while the writer's own view of the anchor stays apart. Taking write away names, in `stands`, the writer's latest sets that still count, so what they set before stands and nothing after does, whatever it claims. Across machines, a user sharing a view with one a machine hosts is that machine's *guest*: what's shared between them goes to and from it, and nothing else, as claims and the blocks those sets reach, never counted as copies. So a reader sees a view on a machine that doesn't host its owner, fetching from the owner's machines as the mount reads, and what a writer sets for it reaches all the owner's machines, which fetch what it's set to from the writer's. Every user's certificates go with the grants, so any machine can tell whose a signature is.

**Remote clients.** A device needn't be a machine. A client, such as an agent running somewhere the mesh doesn't trust with everyone's plaintext, keeps a repo of its own as a cache and connects to one member (`hk node invite <peer> --client [--account <uid>]`, then `hk node join` in the client's repo), where the member listens for clients (`hk node run --clients`, port 4012). That port skips the private network, since a client hasn't the swarm key, but noise authenticates its device key, its peer ID, and the member lets in only the clients it was told to, still certified and unrevoked, and only there, as members only where members connect. Once in, a client is as a machine hosting its user alone, so everything about blocks goes as for one, and `hk mount` works on it as anywhere; but it's asked nothing a member is: no copies go to it for durability, none it holds count, it's told of no members and its roster isn't heeded. In a mesh with grants, the invite gives the client `/mesh/client`, so every member serving its user lets it in, and it's told where they listen for clients and connects to them all, cut off only once they're all away; taking the grant away (`hk node grant rm <peer> /mesh/client`) shuts it out of every one. Without grants, a client forgotten (`hk node forget`) is shut out at once. One revoked is shut out as the revocation arrives. A **thin client** keeps no repo at all, for a sandbox without a disk: `hk node join --thin <ticket>` in a directory of its own leaves just its key and ticket there, and each `hk` command run with it as `--repo` asks the member, reading (`cat`, `get`, `block get`), adding (`add`, pushing the blocks), and keeping, tagging and setting anchors, which the member says as the client's account, fetching first what of a DAG it lacks. **Visitors** are keys outside the mesh: share an anchor with one (`hk anchor share <anchor> <peer> read`, and `write` to let it set it, or `--for 7d` for a while), print it a ticket (`hk node invite <peer> --visitor`), and it joins as a thin client (`hk node join --thin`), reading what's shared with it and nothing else, setting what it may write with sets signed by its own key (`hk add`, `hk anchor set <view> <cid>`), and passing on what it may give (`hk anchor share <view> <peer> read`, then `hk node invite <peer> --visitor` prints it a ticket); members serving the owner let it in where clients connect, hold what it writes for the owner, and shut it out once it's unshared.

**Protected meshes: vaults, held by friends.** Each account has a *vault*, an internal account with a key and a secret of its own (`accounts/` in the repo). `hk protect add <cid>` encrypts a DAG into it: each block with XChaCha20-Poly1305, its key and nonce derived from the secret and the block's CID, so it encrypts the same way every time within one vault, and no way anyone else can predict. Pushing again is idempotent and a vault's own duplicates are kept once, but nobody can confirm a vault holds a file they know, as they could with convergent encryption. An encrypted block is raw, laid out as Peergos lays them: 8 fixed bytes, a dag-cbor list of one block access token, then the ciphertext, the token bound to it as associated data. Nothing checks the tokens yet; they're there so a block can later be shared with someone outside the vault's meshes, who proves knowing the token, without encrypting it again. The vault keeps a *manifest*: dag-cbor whose links to the ciphertext, and to further manifests past 1024 blocks, are plain, so a holder keeps all of it from one keep, and whose sealed bytes say which plaintext CID each ciphertext is, and the root. A holder learns how many blocks there are and how big, and nothing of what they say or how they link. `hk protect restore <manifest>` fetches what isn't here through the vault's meshes, decrypts, checks every block against its CID, and keeps the root. A friend holds a vault in a *protected mesh*: `hk node invite <peer> --mesh <name> --protected --device <vault> --quota <size>` makes them an internal account here whose user is their vault's key (`hk protect id`), and joining with a protected ticket joins as one's vault. Since a mesh's daemon acts for its account, a vault's hears of, holds and serves only the vault's ciphertext, manifests and keeps, and no private claim goes there; the holder keeps what the vault keeps, and takes no more than the quota, which its offers and its acceptance of pushes both respect. `hk node status` tallies what an account has used. Each direction is a mesh of its own: holding for each other is inviting each other.

**Recovering from the passphrase alone.** The first `hk protect add` has the vault keep itself sealed with the user's passphrase (its key and secret, argon2id as the root is sealed, the sealed block saying it's a vault's, which the ciphertext is bound to), and the user's root key as it's sealed in the private mesh, so friends holding the vault hold what it takes to recover all of it. Recovery is social: a machine that's lost everything else asks a friend holding its vault for a new invite to the protected mesh, which carries what the vault has the friend hold sealed, and the manifests it keeps. Joining with it, and the passphrase, brings back the vault, the same key and secret, and the user, whose root key certifies the new machine and is sealed in its mesh again; `hk protect restore` then brings back what the manifests name. A wrong passphrase writes nothing. Block access tokens can be proven and checked: an HMAC of the CID, the asker's peer ID and the time, keyed by the token in the block, good for that block, that asker and five minutes, compared in constant time. Nothing asks for proofs yet: only members reach a mesh, through its swarm key, so sharing beyond a vault's meshes waits on a way in for those who aren't.

Ideas:

- *Failure-domain placement*: describe each blockstore's risk with a set of tags, eg `{living-room, home, new-mexico, us}` is very far from `{bangkok, data-center}` and very close to `{living-room, raid-3, home, new-mexico, us}`, and place replicas to maximize the distance between them. Volumes' risks, found and said, now do this for counting (see durability above); what's open is weighing distance beyond shared risks, perhaps with Ceph's CRUSH, perhaps latency-aware.
- *CAR files* are the interchange format between repos, Kubo included, before any networking exists. Export walks the DAG depth first, writing each block the first time it's reached, which is Kubo's order. A plain export carries no claims, since they say what you've kept and tagged and sign it with your keys, which isn't what sharing a file should share; it says how many it left out. `--claims` carries them, as sections after the DAG, so what comes first is the same CAR and any reader can read it, a dissolved claim being a section under its identity CID. A claim says only what its signature makes it say, so imported claims count where their signer's user does and are only data anywhere else. Import trusts nothing: every block is verified, sections are bounded as go-car's are (8 MiB, headers 32 MiB), and a CARv2's index is ignored, since the repo indexes for itself. Blocks are placed by structure like any others; importing into the offset store would need provenance into the CAR, which isn't a whole file of anything.

## Roadmap

1. **Private DHT for replicating file archives**
2. **Limited distributed mutability and local indexing** (Perkeep parity)
3. **Social networking**: shares, encrypted puts with friends, subsuming website databases for per-user data pods, BAT/delegated distributed access control (DIDs necessary)
4. **Abstract transport**: mounts to anchors for arbitrary RPC and Plan 9-esque file access, proxying across the network

Checklist:

- [x] Kubo hash compatibility for imported files
  - [x] Small file with raw codec
  - [x] Multi-block file
  - [x] Directory
  - [x] HAMT
- [x] dag-pb, dag-cbor and dag-json codecs
- [x] Blockstore that keeps what `hk add` imports
- [x] Retrieval (`hk cat`, `hk get`)
- [x] CAR import/export
  - [x] With what's said of a DAG (`hk dag export --claims`), and all that anchors have been (`--history`)
  - [x] Restoring a user with no device left, from a backup with the sealed root key and the passphrase (`--sealed-root`, `hk device restore`)
- [x] UnixFSv1 indexing in SQL
- [x] Backreference indexing
- [x] Catalog over labelled volumes (the database, the shards)
- [x] Volumes on other devices, attached where they were last seen (`hk volume add/ls`)
  - [x] Catching up with shared flatfs volumes by shard mtimes
  - [x] Replicating until it takes a number of failures to lose a block, counting risks found (disks, machines) and said (`hk volume risk`); since folded into the balance, which counts copies by volume and by node
  - [x] SQLite volumes holding structure, caught up with by generation (`hk volume add --sqlite`)
  - [x] Copying to a volume regardless of disk, eg to carry blocks between machines (`hk volume copy`)
  - [x] Claims on other volumes, dissolved ones stamped by row, following what they're about
  - [ ] Repacking blocks which belong together, eg a UnixFS file's leaves, into a whole file
  - [x] Deltas: blocks kept as git-format deltas on others the store keeps, given with the put (git packs' deltas, as they come), compressed, chains at most 50 deep, made whole before their bases go
  - [x] Finding deltas ourselves (git's way, rolling-hash windows, 6% smaller than git's on ripgrep): what's written over through the mount kept as deltas on the version after it, newest whole
  - [x] Git objects that come whole (loose, or from members) kept as deltas on the same path's next version, each new commit compared with its parents
  - [x] Giving databases' free pages back, only when asked (`hk repo compact`)
- [x] Tagging
  - [x] Tags as `Group` claims, kept as rows (`hk tag add/ls/find`)
  - [x] Untagging, by tombstoning the claims (`hk tag rm`)
  - [x] Keeps, `Keep` claims which say to keep their targets and what they link to: `hk add` keeps what it adds unless `--no-keep` (`hk keep add/rm/ls`)
  - [x] Dissolved claims, named by identity CIDs
  - [x] History as a reference, let go of explicitly (`hk anchor forget`)
  - [x] Anchors as keeps: an anchor holds what it is and was till `hk anchor rm` tombs its sets, whatever names it, so the root's only for convenience (store and node tests of anchors held unkept and unnamed, and let go of)
  - [x] What each keep and anchor holds kept as rows, its reach short of other holders, as blocks and claims arrive in any order, so whether a block's kept, for whom, and how many copies it wants are lookups and a climb over holders, not walks up the DAG; an anchor under another takes the count of the keep above it (a store test checking each change against a walk afresh; the wiki's "What each holder holds")
  - [x] A holder whose reach was missed found by its having none and walked, daily and once on upgrade, as most anchors were when a user was named by a first event (`a_holder_whose_reach_was_missed_is_walked_when_looked_for`)
  - [x] Who's authorized, found stale as a repo opens, worked out again with every holder walked afresh, where before it was worked out alone and a walk made while it was stale stayed short: the likeliest way those anchors were missed (`reach_is_walked_again_when_who_is_authorized_is_found_stale_on_opening`)
  - [x] Forgetting members gone for good (`hk node forget`)
  - [x] Seeing what a key signed (`hk device log --claims`), and what revoking it would cost, before it does
  - [x] Listing what's easily forgotten: anchors no path from the root reaches now, by where they were (`hk anchor ls --unrooted`), and what nothing keeps, by when it was condemned (`hk repo trash`) (`anchors_and_trash_are_listed_by_the_names_theyve_had`)
  - [x] Reporting what's lost, `Lost` claims: `hk lost scan` finds what was held here, never let go of, that something still refers to, and reports it once every member's said it hasn't got it, as a running node does daily (`hk lost add/rm/ls`, `hk node scan-lost`)
  - [x] Saying what's the same, `Same` claims through a lens (each codec's data model, or `unixfs`), checked before they're said and joined (`hk same add/rm/ls`)
  - [x] Kept files saying they're the same as their roots, by their whole CIDs, and those kept before saying so once
  - [x] Reading a whole CID through a layout said to be the same, fetched as blocks and checked whole when it's read whole (`hk cat`, `hk get`, the mount's `cid/`)
  - [x] Members answering for a whole CID: asked for it as a block, one without it sends the `same` claims saying what it's the same as, with their signatures, which the asker follows to a layout if they count there
  - [ ] Bitswap answering for a whole CID, once there's Bitswap: as one block only up to Bitswap's 2 MiB limit; past it, a trustless gateway streaming a layout, never a whole-blob transfer
  - [ ] Thin clients reading a whole CID, which keep no claims to follow
  - [ ] A whole multihash for every file, not only those kept whole
  - [ ] Lenses as ADLs' code by CID (WASM), and `View {adl, target}` blocks
- [ ] Purging blocks immediately, across stores and permission tiers
- [ ] Marking suspect blocks: ones whose links say sizes, or other things, that turn out wrong
- [ ] Querying
- [ ] Perkeep-style claims
- [ ] File mutation
- [ ] FUSE (`hk mount`)
  - [x] Read-only: `cid/<cid>` looked up by name, `anchors/<anchor>` as each is now, `tags/<tag>/<cid>`; reads fetch only the parts of a file they're in, and what isn't here is fetched through the running node; another account's blocks aren't there
  - [x] Fetching only what's read: just the blocks a read or listing needs, not the DAGs under them, all of a read's file parts or a directory's entries in one request
  - [x] Listing without fetching files: a raw entry is a file, as big as its directory says (advisory, as a stat's size is: reading reads what's there)
  - [x] Writable anchors: files written copied to a work directory, renames and removals by marks, the overlay imported once it settles (Kubo-identical CIDs) and the anchor set once per save (`hk mount`, or `--read-only`)
  - [x] Copying what's written to on demand: a file opened to write is filled from what the anchor had a chunk at a time, what's read and written first and the rest in the background; `hk anchor set --lazy` points an anchor at a DAG without fetching it
  - [ ] Moving a file's stored copy to the work directory rather than copying it, when the mesh holds enough other copies
  - [x] Merging concurrent edits of an anchor: sets name the sets they replace (`prev`), and a fork's heads merge three ways against their common ancestor, name by name, conflicts kept side by side, till the next set settles it
  - [ ] Conflict claims, so conflicts are found without merging
  - [x] Modes and mtimes, kept in UnixFS rather than per path outside the DAG: shown, set by `chmod`, `touch` and a mode to create with, kept on each committed file's root as Kubo's `--preserve-mode` and `--preserve-mtime` write them, rows of their own in `unixfs_nodes`, and written out by `hk get` (`a_files_mode_and_mtime_are_kept_and_shown`, `get_round_trips`)
  - [x] Directories' mtimes, moved by what's made, removed or renamed in them and not by files written to, kept on each directory's root and merged as the latest (`a_directorys_mtime_is_when_its_entries_last_changed`, `a_merged_directory_was_changed_when_it_last_was`, `replicas_settle_on_every_write`)
  - [x] Names for anchors: the account's root anchor at the top, a directory made there a new anchor it names by symlink, late bound and per account (`hk anchor root`)
  - [x] Merging a joining repo's root names into the user's, as a head of its own
  - [x] Hard links: a second name, in its anchor or another, for what a file or symlink is now, by its block or copied, each written on its own after; to a file anchor, the anchor itself, as a mount point; so `mv` and `cp -a` move trees with them in (the mesh scenario `edits`)
  - [x] Copies by block: `cp` of all of a committed file, in the work directory or not, names its block, as `ln` now does too, writing nothing (unit tests `a_whole_file_copied_is_its_block_named_again` and `a_committed_file_left_in_the_work_directory_is_copied_by_its_block`)
  - [x] Moving between anchors as a rename: what the anchor had by its block, work files moved still backing their history, mount points as links, the anchors they name untouched; marks hold their blocks till committed; no rename over a mount point drops its link (the mesh scenario `edits`)
  - [x] Mount points: a symlink to an anchor shown as the anchor, a directory of its own wherever it's reached, unless that would loop; directories reached twice are two inodes
  - [x] Committing what's open once it's synced, never a file caught halfway through being written, at a pace that backs off from at once to every 10 min as an anchor's written to often
  - [x] Committing reads only what's new or changed: a work file whose fingerprint holds, and whose ranges are what the anchor has there, keeps its link (`whats_committed_and_unchanged_isnt_read_again`); what a mount left is committed as the next serves (`whats_left_uncommitted_is_committed_as_the_mount_serves`)
  - [x] What's committed folded out of the work directory into the soup, a moment at a time under the lock on changes: moved into the shards or copied out if small, with symlinks, empty directories and the marks the commit took in, so the work directory holds only what's yet to be committed, what's open to write and what the rules skip; a small file written again copied whole as it's opened (`whats_committed_leaves_the_work_directory_and_is_shown_as_it_was`)
  - [x] What's set elsewhere shows, and is merged with what's written here, not hidden or undone by it
  - [x] Every committed version kept whole: a work file's blocks moved out before it's changed, so history costs only what changed
  - [x] Keeping what the root names: the root anchor kept, and mount points links to what they mount, for keeps and collection alike
  - [x] Rules (`.souprules`, gitignore-like, per directory and at the top of the root): detaching application state (`.obsidian/`, `.git/`) into anchors of its own as it's made, a least pace, by name, path or application
  - [x] Rules for value: how many copies, by keeps that say (`hk keep add --copies`, `copies=` in rules), the nearest keep on each path deciding and the most of any path winning, for audits and trims alike
  - [x] Paths from outside the mount: what's at one, its CID, anchor and tags; unlinking a directory whole in one set, reading nothing under it; making a path an anchor of its own (`hk fs stat/rm/anchor`)
  - [x] Keys by name in listings: each node names its account's own key `<login>@<host>`, and `hk fs log`, `hk device list` and `hk node grant ls` show names, or the end of the peer ID for a key unnamed, revoked or sharing a name (mesh scenario `split`)
  - [x] Short names for CIDs: listings at a terminal show the last 12 characters, which any command takes back; piped, they're in full (`--full`; every CID listed on a real repo of 1.2 million hashes found again by its short name)
  - [x] `name@^/` in the mount: a link to each folder what a name is, is in, once however it's reached, older versions through `@@/`, unmounted anchors and kept loose folders included; `cid/<short>` links to the full CID, and `hk fs` takes short names too (mount test `a_name_with_a_caret_after_it_is_the_directories_it_is_in`)
  - [ ] An indexed column of CID ends, so a short name is found without reading every hash: with the next schema change
  - [x] A path's history: each set of the anchor naming it that changed what's there, forks and all (`hk fs log`)
  - [x] Versions in the mount: `name@@/` lists what a name has been, numbered, each dated by `ls -l`, `name@@/-1` the one before now, gone or not, of files, directories and whole anchors (unit tests `a_name_with_at_at_after_it_is_its_versions` and `versions_are_numbered_and_counted_back_from_now`)
  - [x] Tag queries in the mount: `tags/a,b+c,-d/` is a sum of products, looked up and never listed, a whole tag name winning; entries named as directories name them, the first known keeping a shared name and the rest told apart by their hash's start, and found by CID, mark or any directory's name too; a symlink to one is a saved search (unit tests `a_query_is_a_sum_of_products_and_a_whole_tag_name_wins`, `blocks_are_named_as_directories_name_them_and_told_apart_when_alike`, `the_soup_by_cid_anchor_and_tag`)
  - [x] Collections: folders of what's tagged `collections`, `@name` in a tag query, named there as the collection names them, and which hold a file in `hk fs stat` (unit test `a_collection_is_a_folder_of_what_s_tagged_collections`)
  - [x] `ext:` tags at import: `hk add` tags each file with its name's extension, lowercased, with what a compressor's or backup's wraps, as `ext:.tar.gz` (unit test `a_name_s_extension_is_its_tag_lowercased_with_what_it_wraps`; `hk add` itself checked by hand)
  - [x] Files made, renamed or changed through the mount or in a watched folder tagged as they're committed, `ext:` by name and `mime:` as `file` sniffs them, and `hk add` sniffs too (unit tests `what_file_says_is_a_type_and_its_kind` and `what_s_written_is_tagged_by_its_name_and_contents`; mesh scenario `edits`, on machines with no `file`)
  - [x] Attributes: notes, sources and anything an extended attribute says, of contents and so of every copy, said again with their tags of what's saved over them (`hk note`, `hk attr`; unit tests `what_s_said_of_a_file_is_said_of_what_s_saved_over_it` and the mount's `extended_attributes_are_said_of_a_files_contents`, and the mesh tests' `edits`)
  - [x] Search by words over names, notes and tags, what's mounted nowhere included (`hk find`; unit test `words_are_found_in_names_notes_and_tags`)
  - [x] Search in text files too, by an index the node keeps of their words, with what's new read in the background rather than as it's added (unit tests `what_s_new_is_read_once_and_its_words_found` and `words_are_found_in_names_notes_and_tags`; on a copy of a catalog with 42,229 text files, indexed in 7 s)
  - [x] The mtime of what's imported, as an attribute, so that CIDs stay Kubo's; what says none shown as 1970, not when the mount started (unit tests `what_s_imported_says_when_it_was_modified` and `what_s_imported_is_shown_with_its_mtime`, and the mesh tests' `thin`)
  - [x] `Derive`: that one file was made from others, as a PDF from its Markdown, and what's made from something changed since (`hk derive`), said by `hk derive run` of what a command makes from the one file it reads, and kept to be said or not in a watched `hk shell` (unit tests `what_s_made_from_something_is_of_it_as_it_was` and in `making`, and the mesh tests' `edits`)
  - [ ] What's at a path through the mount itself, as extended attributes
  - [ ] `copies=0`: caches the mesh may drop whole under pressure
  - [ ] Detaching files, not only directories
  - [x] Git objects as `git-raw` blocks, named by git's SHA-1, linking as go-ipld-git reads them; importing a repository's loose objects and packs, deltas applied, keeping what its refs name (`hk git import`)
  - [ ] `.git` through the mount as `git-raw`, and exporting objects back into a repository
  - [ ] Live anchors, which are whatever their backing is now, and anchors served by a peer, as 9P mounts
    - [x] Serve claims routing an anchor to a node's service, a 9P2000.L socket its own config names (`hk serve add/rm/show`, `[[serve]]`)
    - [x] The mount reaching an anchor served by its own node, live: nothing cached, `ENOTCONN` while the server's away
    - [x] Anchors served by another of the user's machines, over the mesh, through the mount's own node (`/holokeep/serve/1.0.0`)
    - [x] Other users reaching what's served, as grants on the anchor let them read or write it
    - [x] Persisting what's served as sets, but for what's `QTTMP` (`hk serve add --persist`)
    - [ ] A persisted anchor showing its last set while its server can't be reached
    - [ ] A node serving accounts other than its own
    - [x] The machine's shell, served by the node itself (`shell = true`): Plan 9 style clone sessions on a terminal, as the uid the asker acts as there, never nobody, for whoever may write its anchor, root only by root's own config (`hk shell <anchor> [command]`, unit tests in `shell`, and the mesh tests' `shell`: nobody refused, a command as a mapped user in her groups and home, its exit code, a terminal, and root on its own machine)
    - [x] Machine anchors: a machine serving its shell keeps one, derived from its key, naming its shell; the mount's `machines/` shows them by name, and `hk shell <machine>` opens `machines/<name>/shell` (unit tests in `machine`, the mount's `machines_that_keep_an_anchor_are_shown_by_name`, and the mesh tests' `shell`: by name and by path)
    - [x] No shell says which machine, and why: refused, not served there, not connected, too old, no answer (the mesh tests' `shell`)
    - [x] A shell only for devices the user's root key gave `/serve/shell`, which nothing a device signs gives (`hk device grant`, `hk node invite --grant`; unit tests `only_a_users_root_key_gives_their_devices_what_acts_as_them`, `devices_are_given_the_shell_by_their_users_root_key_alone`, `only_devices_given_the_shell_by_their_root_key_reach_it`, and the mesh tests' `shell`: refused till given, then let in)
    - [x] Tunnels to a machine's own ports, as `ssh -L` does, through its machine anchor, for devices given `/serve/tunnel` (`tunnel = true`, `hk tunnel <machine> <port>`; unit tests `a_tunnel_reaches_a_port_of_this_machines_own`, `hk_tunnel_carries_connections_both_ways`, and the mesh tests' `tunnel`: refused till given, then two connections carried)
    - [ ] Tunnels through a machine to other hosts
- [ ] P2P private mesh
  - [x] Joining: swarm key, members, tickets, mDNS, identify (`hk node id/invite/join/run/peers`)
  - [x] Fetching DAGs from other nodes (`hk dag fetch`, and `cat`/`get`/`dag export` through a running node)
  - [x] Advertising under-replication, sightings, recruiting by rendezvous hashing (`hk node run --copies`, `hk node audit`)
  - [x] Noticing structure to holders, for backrefs and claims
  - [x] Auditing as a trickle: what's arrived and a random sample each tick, paced by what it finds; full audits only when asked (`hk node status`)
  - [x] Trimming surplus copies once they're worth less than their space, confirmed with members first, lowest-ranked first (`hk node run --low-water/--high-water`, `hk node trim`)
  - [x] Copies weighed against the cost of space rather than counted: more where space is spare, fewer where it's short (`--capacity`, `--copy-loss`; a node test fills three nodes past `copies` and trims one back as it fills)
  - [x] A copy's worth to its node as a cache: leaves read here for its own ends (a mount, `hk cat`, the gateway) are worth about how many times they're read in a `ttl`, besides their durability, so what's used is kept till space costs more (checked in the mesh suite's `cache` scenario)
  - [ ] Estimating the chance of losing a copy from what's lost
  - [x] A capacity, the most kept here, and handing off copies that aren't surplus to members with room before letting go (`hk node run --capacity`, once `--target`)
  - [x] Trimming what's used least here first, by the same count as a copy's worth as a cache, so what a node holds under its capacity settles into what's wanted; a member with no room isn't chosen to keep anything
  - [x] Trims walk from the least used up, each where the last left off, by a rank that orders as the fading counts do at any time and so is indexed once (`uses` tests of the walk and the rank)
  - [x] Audit and trim as one trickle over one walk, weighing each page both ways, in place of the audit's random sample and trim's own timer, with no change to what's sent between members (a node test of the trickle trimming its page and pausing; a durability test of the walk kept)
  - [x] A copy newly sighted elsewhere queues the block here for the next trim, as perhaps spare now (a durability test of the queue; the node test of the trickle's trim takes it)
  - [x] Placement per volume: each volume's capacity stated (`[volume.<name>] capacity`, the repo's own volumes the node's `capacity`), none guessed, so one without takes no copies and a node with none won't start; volumes on one filesystem sharing a fill; new leaves on the cheapest volume with room, trim weighing a copy against its own volume's cost and moving it to a cheaper one here rather than letting go, never beside a copy on the same disk; the node offering its cheapest (store tests of placement and moves, a node test of a trim moving a leaf)
  - [x] A capacity as a share of the room on a volume's filesystem (`"50%"`: what's kept there and what's free, which holds as the volume fills and moves as the rest of the disk does); the repo's own database and shards one volume, `[volume.default]`, and a repo with no config given one stating half the room (config tests, a store test of a new repo's share holding as a leaf's kept)
  - [x] Claims collected once they've nothing left to say: retracted, or nothing they're about left; sets once tombed, by `hk anchor forget` or `hk anchor rm`, tombs and signatures after what they target, `device`, `name` and `grant` never; a member keeping a tomb while it holds what it retracts (store tests of each kind, a collect test of a member's answer); a sign leaves its place in its key's chain (unit test `a_collected_sign_keeps_its_place_in_its_chain`), and a wave of it goes in turns (`a_wave_of_whats_due_goes_in_turns`)
  - [x] Copies counted by volume and by node, `k_volume` and `k_node`, each copy worth half what it adds to each, so one disk a machine is as before and a node settles for a second copy on another disk when no other node will take one, letting it go alone once it's worth less than its space; `hk volume replicate` gone into it (the wiki's "Bits and access"; balance tests of the halves, a store test of second copies, a node test settling for another disk and trimming it); a volume another member mounts never trimmed here, as that would take its copy too (the mesh suite's `shared_volume`, two machines mounting one volume)
  - [x] `q_node` measured, not said: the share of the time members were out of reach from here, fading over the `ttl`, `copy-loss` its prior worth one member watched for a `ttl`, so copies across nodes are weighed by how often nodes are really away (`hk node status` shows `node loss`; a presence test of a member away half the time, balance tests of the weighing)
  - [x] A keep reaches a member holding its target only on a shared volume: claims found on a volume are read into the claim index, and a full node still takes claims it's sent (the mesh suite's `shared_volume`: beta hears of alpha's keep and reads the file off the volume with no network; store and push tests)
  - [x] Structure copied to another volume here when no member will take a copy, never moved: the catalog's own copy stays as the index, and trim thins the extra one; the claims about a block go wherever it's copied, dissolved ones as files named by their CIDs, with their signers' certificates (a store test rebuilding a catalog from that volume alone; a node test settling and thinning structure)
  - [x] A volume another node writes to, found by catching up, is never trimmed here, before any sighting (`shared_volume` trims before beta has seen alpha's copies; fails without it)
  - [x] Superblocks: each volume carries, per node, its key and the mesh's sealed with the passphrase, the sealed root, the config, its volumes and members; `hk volume seal`, and `hk volume restore` as a fresh node or `--same-node` (the mesh suite's `superblock`: the keep and the file come back, and the same node is in the mesh again)
  - [x] Advertising what's let go of, so sightings of members connected since needn't expire
  - [x] How long a member may be away before its copies are made again elsewhere, as how long sightings last (`ttl` in `config.toml`; `hk node status` says it, checked in the mesh tests)
  - [x] What the daemon, mounts and commands are doing: who's writing to the database, by `/proc/locks`; each one's threads, CPU, disk reads and writes and open files, by `/proc`; and what each says it's busy with and what found the database busy (`hk node activity`; unit tests in `doing`, and tried on a stuck mount)
  - [x] Which build the daemon and mounts run: `hk node version` says, of each, whether it's this build, another, or one replaced since it started, as by an install, so wanting a restart (found in `/proc`, so even an old daemon is; checked in the mesh tests by replacing a mount's binary under it)
  - [x] Trimming leaves of kept files: a file goes whole, or is split into blocks of its own once any leaf goes
  - [x] Holding what's kept: a keep is only added by a node holding all of what it keeps, fetching what isn't here first (`hk keep add`), so a keep added while what it keeps is being collected keeps a copy alive, and the trickle replicates it. Slippage then needs no timeout to be safe, only to be prompt
  - [x] No frontiers: a keep holds all its targets link to, so nothing set years ago stops it holding a version later wanted; `beyond` and `hk keep add --shallow` are gone, and a repo with a keep that stopped at a frontier is refused till it's let go of (`a_repo_whose_keeps_stopped_at_frontiers_is_refused_till_theyre_let_go`)
  - [x] Collecting garbage: what nothing keeps, judged by backrefs, condemned and let go of after a week once every member's said it doesn't keep them (`hk node collect`; `hk node run --no-collect` to turn it off)
  - [x] Collecting top down: roots first, then what they leave unreferenced as of when they were condemned, structure too, in batches
  - [x] Noticing files imported in place which have gone or changed: watched while the node runs, sampled by the trickle, swept in the background at startup; members are told, and make up the copies
  - [x] Anchors: empty identities (identity CIDs of 16 random bytes) which are whatever their latest `Set` claim says; a kept anchor references only what it is now, so what it was is collected after the grace period (`hk anchor new/set/show`)
  - [x] Files imported in place as mounts on anchors, kept through them, and imported again as they change; the path is known only to the node with the file (`hk watch add`)
  - [x] Watching apart from `--nocopy`: listing what's watched and how stale, stopping, `.souprules` skips for watched directories (downloads under way built in), unchanged files not read again (`hk watch add/ls/rm`)
  - [x] Relays: members which can't reach each other connect through a member that relays, and punch through to each other where they can (`relay = true`, `hk node status`)
  - [x] Device names: each device names itself by its hostname, and any may name another, shown by every member (`hk node name`, `hk node peers`)
  - [x] Looking over the mount's work directories, and letting one go (`hk overlay ls/rm`), with what may not need to be there said when the mount starts
  - [x] A trustless gateway: what's public over HTTP, raw blocks and CARs, fetched through the node if need be, what's private as missing (`hk node run --gateway`); every member hears what's public
  - [ ] *If someone asks for it:* reading from a browser, for a device that's none of the user's machines. A web reader the gateway serves, a static page holding a capability in the URL's fragment (never sent), fetching sealed blocks with block access token proofs and opening them in the browser; and requests signed with a key the page keeps, registered as a visitor, for what's private (HTTP Message Signatures, one request each, no handshake). Left out for now: the door already reads sealed anchors for `hk` anywhere, a user's own machines are members, and a browser is one more way in to guard
  - [ ] A relay that isn't a member: relaying without the swarm key or the mesh's blocks
  - [ ] Kademlia provider records, once broadcast wants don't scale
  - [x] Measuring how far apart members' clocks are, advisorily (`hk node clocks`)
  - [x] Checking how safe blocks are: where each one's copies are and what they risk, against its target, from sightings or asking members (`hk block where`, `hk dag health`, `hk fs stat --copies`, `--ask`)
  - [ ] Proving copies: members answering a challenge with a hash of the block, for media that don't look after their own integrity
  - [x] Configuration beyond the command line: a node's tunables, such as how often it pings and how long it waits, so tests can run them short and nodes in one mesh can differ; and the mounts a node keeps, so it runs as a service (`config.toml`, `hk config`, `hk node service`)
  - [x] `hk config show` lists every key, those unsaid commented out as their defaults, so a file can be started from it (`hk config show > ~/.holokeep/config.toml`; a unit test reads what it shows back as what it was)
- [ ] Public Amino DHT
  - [x] `Public` claims, in `serve` or `announce` mode, and what each reaches kept as blocks arrive, so whether a block's public is one lookup; a kept file's whole CID is public if its layout is (`hk public add/rm/ls/check`)
  - [x] Public anchors and groups: what an anchor is now, with what it mounts, or a group's members, kept by unit as they change (`hk public add --tag`)
  - [x] A swarm of its own for Amino, with a key of its own and no private network: its DHT (`/ipfs/kad/1.0.0`) and Bitswap 1.2.0, answering wants for what's public and what was fetched to be shared, and saying what's private or missing isn't had alike, after a floor of time (`hk node run --amino`)
  - [x] Bitswap fetching from Amino, for what the mesh hasn't got, of a CID nothing here links to so asking says nothing of what's private: providers looked for in the DHT, shared back on request, never announced, unless fetched to be kept to oneself (`hk dag fetch [--amino] [--private]`)
  - [x] Providing announced roots on Amino, and reproviding them: an anchor as what it is now, a tag as its members; withdrawn once private again (`amino-server` for a DHT server on a LAN)
  - [x] Seeking who has a block a stalled fetch waits on, in the DHT and of a delegated router (Routing V1 HTTP, `delegated-ipfs.dev` by default): asked only of a fetch that's had nothing for a moment, of what's under the roots rather than the roots, and what it finds joined to the DHT, so it's asked less as more's known (`amino-routers`)
  - [x] Fetching from trustless gateways a router finds, over HTTP (`/https`, `/tls/http`): each block as `?format=raw`, checked against its CID, a few at a time from each
  - [x] QUIC beside TCP, listening on the same port over UDP and dialling whoever lists it alone (checked against a Kubo node on QUIC alone)
  - [x] Peers reached only through a relay (`/p2p-circuit`), and DCUtR punching through to them from there, the relayed connection closed once it has (checked against a Kubo node behind a Kubo relay)
  - [x] Behind a NAT, a slot reserved on two relays and the node reached through them, punched through to by whoever dials it there (checked with an hk node behind a NAT, fetched from by a Kubo node that can only reach it through a relay)
  - [x] Serving on Amino what the mesh makes public but isn't here, fetched from members as it's wanted, so a member keeping little, past its capacity, serves it all (checked in the mesh suite's `amino` scenario)
  - [x] Credit: what a peer on Amino is worth when it asks, by what it's given against what it's taken, fading over the `ttl`, a stranger at how cooperative the node is (unit tests of the posterior)
  - [x] What's served to Amino's peers, by their credit, counted beside a leaf's uses here but apart from them (`served` in `uses`; a unit test)
  - [x] `cooperative`: the share of capacity given to the public, taken out of it: a leaf the node's own worth wouldn't keep is held while what's served of it is worth what the share costs, `P/(B − P)`, and the node's own copies cost `(S − P)/(C − S)` (unit tests of the weighing and the costs)
  - [x] The public's lease: asking holds a block from collection for the asker's credit's worth of a `ttl`, set, never added to (unit tests of the lease and of collection passing over it)
  - [x] Fetching from Amino through a member that's in it, for one that isn't: the members hosting its user asked in turn, what one fetched then had of the mesh (`/holokeep/amino-fetch/1.0.0`)
  - [x] How the node is in Amino: where it's reached, server or client of the DHT, its routing table, who's connected and as what, and the last dial that failed (`hk node amino [--peers]`)
  - [x] Joining Amino by the peers known last time (`amino-peers`), its bootstrap peers, mostly RSA, only while too few were kept, and let go of once 20 others are known; peers named by key hash (RSA, ECDSA) never kept to start from, though routed through like any other once found (unit test `peers_named_by_hash_are_never_kept_and_bootstrap_peers_only_when_too_few_are`; checked by hand against the real DHT: 114 peers kept, none hashed, then joined from them alone to 149 in the routing table)
  - [x] Checked against Kubo 0.42 both ways: each fetching what the other announced, found through the DHT, and what's only served got by a Kubo node peering hk (`tests/mesh/kubo.sh`)
- [ ] BitTorrent bridging
- [ ] User ownership model
  - [x] A user's root key certifies its devices; claims count only when an authorized device signs them; revoking a device signs again what it said before it was lost (`hk device list/revoke`, certificates in `hk node invite` tickets)
  - [x] Revoking reaching all a device was let in to: its `/mesh/machine` and `/mesh/client` in each of the account's meshes, the anchors it served, its place in `machines/`, the users members said it hosts, and its open sessions, ended within 10 s (unit tests `a_revoked_machine_serves_nothing_and_goes_by_no_name` and `a_revoked_device_still_connected_loses_its_sessions`, and the mesh tests' `revoke`, in a second mesh too)
  - [ ] Taking back what a revoked device knew: a new swarm key, new read keys for what it could read
  - [x] No user until a mesh; the root sealed with a passphrase, in the mesh, so any node can invite or revoke
  - [x] Signatures by the batch, chained per device, so revoking cuts at a signature rather than a time and backdating is out (`hk device log`)
  - [x] Several users to a catalog, with the daemon acting for the host's users (`hk node run --shared`, `hk whoami`)
  - [x] Who a mesh user is on each machine: its one account as a user of the host, or a `[[user]]` entry in `config.toml` over that, else nobody, as is anyone with accounts under several host users till an entry picks; root only by an entry in a repo root owns; served anchors' attaches carry that uid (`hk account as`, unit tests of each rule in `runas`, the served attach's uid in `a_member_reaches_an_anchor_another_serves_as_that_node_says`, and root, nobody and a root-owned entry in the mesh tests' `accounts`)
  - [x] Listing a repo's accounts: the host's users, their vaults, accounts served for someone not on the host, and friends' vaults held in protected meshes, told by their mesh, with each one's keys, meshes, keeps and space (`hk account ls`, checked in the mesh tests' `accounts`, which fails if a friend's vault is told by its uid)
  - [x] A node in several meshes, each its own swarm, members and daemon, for one of the host's accounts (`--mesh`, `--account`, `hk node meshes`)
  - [x] Users sharing a mesh: one daemon serving several accounts, machines saying which users they host, proved by device keys, and each user's blocks only on the machines hosting them (`--account` on the main mesh, `/holokeep/hosts/1.0.0`)
  - [x] Each account's blocks its own: what it put here or keeps, served, audited and noticed only to its mesh
  - [x] Grants: a mesh's machines and users as a history of claims operators sign, worked out alike everywhere, taking away undoing what was concurrent (`hk node grant`, `/holokeep/grants/1.0.0`)
  - [x] Grants on anchors: users share their views of anchors to read or write, passing them on, with `stands` taking write away (`hk anchor share`), between accounts sharing a repo
  - [x] Across machines, as guests: readers on machines that don't host the owner, and writers' sets reaching every machine of the owner's
  - [x] Remote clients: a user's device that's no machine, keeping a repo of its own as a cache, connecting to one member without the mesh's key and seeing only what its user may, its copies counting for nothing (`hk node invite --client`, `hk node run --clients`)
  - [x] Thin clients, with no repo of their own, for sandboxes without a disk: a key and a ticket, each command asking the member (`hk node join --thin`)
  - [x] Clients of the mesh, not one member: `/mesh/client` lets a client in at every member serving its user, members say where they listen for clients, and a client connects to them all, or a thin client to whichever answers
  - [x] Visitors: keys outside the mesh that users share views of anchors with, reading those and nothing else through a member, as thin clients (`hk anchor share <anchor> <peer> read`, `hk node invite --visitor`)
  - [x] Visitors writing: sets signed by their own keys, pushed with what they reach, held for the owner (`hk anchor share <anchor> <peer> write`)
  - [x] Visitors passing on: grants on views signed by their own keys, to users or other visitors (`hk anchor share <anchor> <peer> grant`)
  - [x] Expiry: shares for a while, gone by each machine's clock, and what was passed on with them (`hk anchor share … --for 7d`)
  - [x] Devices apart from machines: the owner's account signing with a device key of its own, the machine key's certificate retracted and what it alone signed signed again, the machine still the mesh's by its grant, serving what it served by its name; the machine making a mesh split from the start (`hk device split`; unit test `a_split_gives_the_account_a_device_apart_from_the_machine`, which fails without the re-sign, the machine still known or a catalog opened before refused, and the mesh tests' `split`)
  - [ ] Groups: named roles beyond one mesh
  - [ ] Shared anchors, deliberately: documents several users write to
  - [x] Adding files and reading as another account through the daemon: the host user's `hk` imports their files and writes what it reads, passing the daemon only blocks, so it reads nothing of theirs, not even what descriptors would give it (`hk add`, `cat`, `get` against another user's repo; unit test `an_account_puts_and_gets_its_own_blocks`, and the mesh tests' `local`: dana adds and reads back a file and a directory, can't add what only root reads, and neither she nor the owner reads the other's)
  - [x] Changing the passphrase: the root and vault sealed again, the old seals retired everywhere once the retraction reaches them (`hk device passphrase`; unit tests `a_new_passphrase_retires_the_old_seal` and `a_new_passphrase_seals_the_vault_again`, and the mesh tests' `passphrase`: the old one refused on both machines, the new one taken, then changed back)
  - [x] Committing to the next root key, once, by its hidden name (sha2-256 of the public key, so unseen till used and its kind fixed), sealed under a recovery code (KERI's pre-rotation), in the user's first event, brought by tickets and `--sealed-root` backups (the mesh tests' `recovery`: the code opens the key on both machines, the passphrase doesn't, and the backup `restore` brings it)
  - [x] A user named by the hash of their first event (a `user` claim: first root key and the commitment), not their root key, so a copy of the root can't make a rival commitment under the same name; root keys stand for their user, so naming an older user moves nothing (`hk device recovery`; unit tests `a_user_founded_now_is_named_by_a_first_event` and `a_user_named_by_their_root_key_is_named_by_a_first_event_once`, the mesh tests' `recovery`, and a rehearsal from a 0.4.1 mesh, where the other machine took the name up)
  - [x] Rotating the root key to the key committed to, with the recovery code: the user keeps their name, the new root signs again what the old one signed up to its last sign, and two rotations from one event void each other (unit tests that fail without the re-sign and the rival check; the mesh tests' `rotate`: the old code opens nothing, the new one does, and both machines' devices stay certified)
  - [x] Protected meshes: friends holding a vault, encrypted, to a quota (`hk protect add/ls/restore/id`, `hk node invite --protected --quota`)
  - [x] Proving and checking block access tokens
  - [ ] Sharing protected blocks beyond a vault's meshes, by token, which needs a way in for non-members
  - [x] A claim that went missing on its way had within a `ttl`, whatever lost it: members compare, in 8 bytes a block, which claims stand on what they both hold, and each notices the other where they differ (`whats_said_of_a_block_is_had_by_comparing`)
  - [x] Claims noticed before what they're about: a notice's blocks are wanted together, so a keep noticed with what it keeps goes with it, and any push takes what links to it along after; a signature is noticed by what it signs, not its key or chain
  - [x] Recovering from the passphrase alone: the vault and root sealed where friends hold them, brought back by a friend's re-invite
- [ ] Peergos BAT with friends
- [x] Capabilities: sharing by key, from ciphertext no member guards (see the wiki's Capabilities page)
  - [x] Snapshots: a sealed tree, keys derived down it, padded, and a capability on its root (`hk cap export/import`)
  - [x] Sealed anchors, read-only: owner keys, heads, views judged by their own keys, sealing what's changed, manifests the vault keeps, kept current by the node, held by friends' protected meshes, read from a CAR or at a holder's door by anyone with the capability, who remembers the head it read and refuses an older one offered as the latest (`hk cap publish/unpublish/ls`, `hk node run --door`, `hk cap import --from`)
  - [x] Mount points: sealed `mounts`, publishing and reading through what's mounted, and sharing a folder makes it an anchor (`hk cap publish <folder>`)
  - [x] Writing by capability: writer keys judged by the owner key's grants, write capabilities writing at a door or to a CAR, the owner's machines taking writes in and merging forks, and taking write away (`hk cap grant/write/take/writers/revoke`)
  - [x] Revoking read: new read keys by epoch, unchanged entries keeping their ciphertext with their keys said, readers by keyring of sealed boxes, and sealing again and forgetting the past (`hk cap rekey/reader/readers/unread/reseal`)
  - [x] The vault as a capability: the soup protected as sealed anchors only its owner reads, kept current, and read back after a recovery (`hk protect soup/recover`)

## Open questions

**Privacy and trust**
- Encryption vs deduplication: encrypting blocks defeats deduplicating them.
- Dedup reveals structure, which could be useful user-facing, and is a leak otherwise.
- Metadata is more sensitive than data.
- A threat model for each tier.
- Node eviction if a computer is stolen: key rotation, etc.
- Stochastic placement raises safe-harbor questions: whose drive is holding what?

**Claims**
- Pin claims: distinct from Kubo's pins, "pin to this particular node". These may work better out of band, since it doesn't make sense to transport claims about where an object should live.
- Should mutations be administrative claims too? CRDTs and live shared editing eventually, but by a long shot the priority is repo curation.
- Do claims need their hashes "just in case"? Only if something references them, which happens if the claim exists elsewhere in the DHT and someone wants to talk about it; but then they could ask for the block and match it to the object. At a few dozen bytes each, even millions of claims are only tens of megabytes.

**Mounts and mutability**
- What if something anchor-shaped signalled a mutable mount into a host filesystem? It could be referred to in CAS, but rather than traversal going through ordered claims, it defers to some handler. This would allow much better interoperability, and even navigating the filesystems of my different computers completely abstracted from where they are.
- This might also be the key for mutable files. A major problem with IPFS's MFS is that every mutation has to rehash up to the root, and delaying risks data loss and doesn't play nicely with a private DHT. What if instead you mount a single file like this, hooked into a CRDT scheme so changes propagate at the speed they need to, and eventually recommit it to immutability?
- Anchor mounts are named ports: simple transport with no assumed protocol.
- Apps as pure functions over the soup? See VLAD in [RESEARCH.md](RESEARCH.md).

**Replication**
- The write path: what happens when a new file is added at an access point, before it's replicated?
- The audit/repair loop, and diversity weighting for replica placement.

**Storage**
- Coalesce existing files as large blobs, promoting their blocks to offset blocks (kept files do this at import); and chunk large blocks automatically.

## Development

```sh
cargo build --release
hk=target/release/hk
$hk add <path> [--no-keep]          # store it, printing CIDs like `ipfs add -r`, and keep it
$hk add -n <path>                   # only print CIDs, like `ipfs add --only-hash`
$hk add --nocopy <path>             # keep contents in place, like Kubo's filestore
$hk watch add|ls|rm <path>          # import in place and again as it changes, on an anchor
$hk overlay ls|rm <anchor>          # the mount's work directories, and letting one go
$hk cat <cid>                       # a file's contents
$hk get <cid> -o <path>             # a file, directory or symlink
$hk mount [--read-only] <dir>       # the soup, anchors writable, until interrupted
$hk block get <cid>                 # a block's bytes
$hk refs [--back] <cid>             # a block's links, or what links to it
$hk tag add <name>[,<name>] <cid>... # tag blocks, with a Group claim each
$hk tag ls <cid>                    # a block's tags
$hk tag find <name>                 # the blocks with a tag
$hk note <path> <text> [--from <url>]  # say something of a file or folder
$hk attr ls|get|set|rm ...          # what's said of it, and anything else to say, as extended attributes
$hk derive add <made> <from>... [--by <how>]  # say what it was made from
$hk derive run [--by <how>] <command>...      # run it, and say what each file it wrote was made from
$hk derive ls [<path>] [--stale]   # what's made from what, or only what's out of date
$hk find <word>...                  # what's in the soup, by names, notes, tags and text
$hk keep add|rm <cid>...            # keep blocks and what they link to, or stop
$hk anchor new                      # an empty identity to hang claims on
$hk anchor set <anchor> <cid>       # say what an anchor is now
$hk anchor rm <anchor>              # let go of it: tomb its sets, and what only it holds goes
$hk anchor show <anchor>            # what it is, and its history
$hk fs log <path>                   # each version of what's at a path, as the mount shows it
$hk serve add <anchor> <service>    # answer an anchor live from this node's [[serve]] service
$hk shell                           # your shell here, keeping what its commands make from what
$hk derive seen [<path>] [--sign|--forget]   # what they were seen to make, to say so or not
$hk shell <machine> [command]       # a shell on a machine (or a shell's anchor or soup path), as you there
$hk tunnel <machine> <port> [--here <port>]  # a port of a machine's own, reached from 127.0.0.1 here
$hk anchor root                     # this account's root anchor, the top of hk mount
$hk keep ls                         # what's kept
$hk tag rm <name> <cid>...          # untag blocks, with tombs
$hk dag export <cid> -o <file.car>  # a DAG as a CARv1, like `ipfs dag export`
$hk dag export <anchor> --claims --history -o <file.car>  # all of it: claims, anchors followed, every version here
$hk dag export <anchor> --claims --sealed-root -o <file.car>  # and the root key, to restore with its passphrase
$hk device restore                  # be the user again, from a sealed root key imported here
$hk dag import <file.car>...        # CARv1 or v2 files, like `ipfs dag import`
$hk repo stat                       # blocks per volume and form, and each database's bytes and free bytes
$hk repo compact --dry-run          # what compacting would give back; prints volume, before, after, outcome
$hk repo compact                    # give databases' free pages back to the filesystem
$hk volume add <name> <path>        # keep copies on another drive, attached whenever it's there
$hk volume add --sqlite <name> <file.db>  # ...as a database, holding structure as rows
$hk volume ls                       # volumes known, attached or not
$hk volume risk add <name> <risk>   # say what volumes fail together: a house, a person
$hk volume risk ls                  # every volume's risks, found or said
$hk volume copy <name> [cid...]     # copy DAGs, or everything, to a volume wherever it is
$hk node id                         # this node's peer id, to be invited by
$hk node invite <peer-id>           # let a machine into the mesh, certifying it as a device, with
                                    # the user's passphrase (the first makes the user); prints a secret ticket
$hk node join <ticket>              # join a mesh, and become a device of its user
$hk protect add <cid>               # encrypt a DAG into this account's vault, which friends hold; prints its manifest
$hk protect restore <manifest>      # fetch, decrypt and keep a protected DAG
$hk node meshes                     # the meshes this node is in, and whose each is (any node command takes --mesh)
$hk whoami                          # the account this acts for: uid, device key, user
$hk account ls                      # every account here: what it is, keys, meshes, keeps, space
$hk account as [<user>]             # who a mesh user acts as on this machine, and why
$hk device list                     # the user's root key, and each device, certified or revoked, if forked, and what it's given
$hk device grant /serve/shell <device>...  # give devices a shell on your machines, with the passphrase (--rm takes it)
$hk device log <peer-id>            # a device's chain of signs: CID, the one before, when, how many claims
$hk device revoke <peer-id> [--until <sign-cid>|<secs>]  # revoke a device, with the passphrase; what it
                                    # signed up to that sign still counts (HK_PASSPHRASE, if set, is the passphrase)
$hk device passphrase               # change the passphrase; the old one opens nothing once the others hear
$hk device recovery [--check]       # name a user made before 0.5.0 by a first event, committing the root to the
                                    # key to succeed it under a recovery code printed once; --check says whether
                                    # a code opens it (users made now get theirs at the first invite)
$hk node run [--listen <addr>] [--copies n]  # run in the mesh (default /ip4/0.0.0.0/tcp/4011),
                                    # trickling copies to members until it takes n failures to lose each
$hk node peers                      # members, and which are connected
$hk node status                     # connected members, blocks, the trickle's pace, free space
$hk node version                    # whether the daemon and mounts run this build, or want restarting
$hk node trim                       # let go now of every copy here the mesh can spare
$hk node collect                    # condemn what nothing keeps, and let go of what's due
$hk node audit [--copies n]         # have the running node audit every block now
$hk dag fetch <cid>                 # fetch what isn't here of a DAG from the mesh
```

The repo is `~/.holokeep` unless `--repo` or `HOLOKEEP_REPO` says otherwise.

Every layer is tested against an independent implementation:

```sh
git submodule update --init         # ipld/codec-fixtures
cargo test                          # unit tests, codec fixtures, quick fuzzing
PROPTEST_CASES=1000000 cargo test --release differential   # long fuzzing
scripts/kubo-compare.sh             # every CID vs Kubo, then store and get back; needs `ipfs`
LARGE=1 scripts/kubo-compare.sh     # adds >1 GiB files
scripts/git-compare.sh              # git objects vs git and Kubo, loose and packed; needs `ipfs`, `gpg`, `sqlite3`
scripts/mount-stress.sh [seconds]   # writers and readers at once through a real mount, beside compacts and a held lock
tests/mesh/run.sh                   # a mesh of real nodes, daemons and mounts, in containers
tests/mesh/kubo.sh                  # Amino against Kubo's DHT and Bitswap, in containers; needs `ipfs`
```

The mesh tests run each node in a rootless [Podman](https://podman.io) container on a network of its own, with the `hk` just built bind-mounted in: joining, writing on one node and reading on another, a node joining late, and a node cut off from the network, so both sides change the wiki, then put back, so they merge. Nothing runs as root on the host. Podman needs subordinate IDs for your account, once: `sudo usermod --add-subuids 100000-165535 --add-subgids 100000-165535 $USER && podman system migrate`. `KEEP=1` leaves the containers to look at; `tests/mesh/run.sh write_read late_joiner` runs scenarios by name, in order.

Repos made by earlier builds must keep opening. Each store creates its tables if they're missing and adds the columns it needs, so opening upgrades a repo in place; `tests/fixtures/repos/` holds a repo made by each schema since there were real ones, and a test opens every one and checks it has all it had. Whenever the schema changes, add one with `scripts/make-repo-fixture.sh <date>` and keep the old.

The reference documentation is a wiki kept in the soup itself, the anchor its author's root names `wiki` (`~/soup/wiki` under `hk mount ~/soup`), and snapshotted into `docs/wiki` from time to time with `scripts/snapshot-wiki.sh`, a fallback while the soup earns trust. Edit it there, not in `docs/`.

| Module | |
|---|---|
| `varint`, `multihash`, `cid` | Multiformats primitives |
| `block` | Blocks, which always match their CID |
| `store` | The blockstore traits, routing store and stores |
| `pb`, `unixfs` | dag-pb framing and UnixFSv1 nodes |
| `chunker`, `dag`, `hamt`, `import` | Importing files and directories |
| `export` | Reading them back out |
| `serde`, `model`, `dagcbor`, `dagjson` | The data model and its codecs |
| `canon` | Tracking whether decoded data was canonical |
| `codec_fixtures`, `differential` | Fixture and fuzz tests |
| `dagpb`, `ipld` | Earlier experiments, not compiled |
