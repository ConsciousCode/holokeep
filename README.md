# Holokeep

[<picture><source srcset="./static/AI-X-dark.svg" media="(prefers-color-scheme: dark)"><img src="./static/AI-X-light.svg" alt="AI:X" width="auto" height="32"></picture>](https://0rwx.com/) [![CC BY-SA 4.0][cc-by-sa-image]][cc-by-sa]

[cc-by-sa]: http://creativecommons.org/licenses/by-sa/4.0/
[cc-by-sa-image]: https://licensebuttons.net/l/by-sa/4.0/88x31.png

Conventional filesystems are incredibly useful. They provide a unified interface for coordinating impossibly heterogeneous data in the form of "files" across multiple systems. However, the cost of this utility is the tyranny of *location*. A file must always "live" somewhere under a rigid ontology communicated by hierarchical directories. Does the album name or the year it was released come first? Where do you put a "School" folder? They must have a unique name even when that name would be meaningless - "Cat.jpg", "Cat (1).jpg", "Cat (1)-backup.jpg", "Cat (1) (1).jpg". Placing a file entails a decision about which drive it exists within, tying its lifetime to the health of the drive itself. There is no formal way to tie a backup to its file, particularly when that file is edited. Given long enough, any filesystem succumbs to entropy and the only choices are to give up or continue pushing the boulder against the gravity of decay.

What if files didn't have a location? They could be pure objects identified by their content found by their intrinsic attributes. They could exist on any of your drives, computers, or even your friends' computers without worry that anything had changed. They could be in multiple locations at once so you don't have to worry about drive failure.

This is **data soup**, a content-addressable storage model where location is not tied to an object's identity or meaning. The name anchors intuition to data as a fluid which flows to fill the shape of its container, its particles roughly fungible at a high level, with larger chunks (files and objects) suspended in it and no identifiable location for anything. Objects are identified by their content and organized through relationships, not paths or hosts. The medium is homeostatic through anti-entropy replication and stochastic garbage collection acting in tension to return to a steady state. Semantics are contextual and relational; applications interpret objects in terms of the local graph of links and descriptors that surround them.

**Holokeep** is a particular implementation of this storage model.

- [What works](#what-works)
- [Getting started](#getting-started)
- [Vision](#vision)
- [Principles](#principles)
- [What's next](#whats-next)
- [Development](#development)

| To read | |
|---|---|
| [Wiki](docs/wiki/Data%20Soup.md) | How each piece works: formats, protocols, the mount |
| [Commands](docs/commands.md) | What `hk` does, a line each |
| [Design](docs/design.md) | Why it's this way, and what's still open |
| [Roadmap](docs/roadmap.md) | What's to do, and what's done and how it's checked |
| [RESEARCH.md](RESEARCH.md) | Further reading |

## What works

Holokeep is early, and its formats and protocols still change, though repos made by earlier builds keep opening. It runs on Linux. Its one command is `hk`.

- **Importing.** `hk add` gives files and directories the same CIDs as Kubo's `ipfs add` under the `unixfs-v1-2025` profile. Whole DAGs go in and out as CAR files, and Git repositories' objects can be imported.
- **The soup as a filesystem.** `hk mount` shows it through FUSE. What you write there is committed as you work, and every version is kept until you say otherwise: `notes.md@@/` lists what `notes.md` has been, and `photos.zip@zip/` is what's in `photos.zip`.
- **Finding by more than a path.** Tags, notes and other attributes are said of a file's contents, wherever it's found. `tags/music,live/` is a folder of what has both tags, and `hk find` searches names, notes and tags, and the text of files once a running node has read them.
- **A private mesh.** Your machines join by invitation, connect directly or through a relay, and read each other's files. Copies spread by what would have to fail to lose them, two disks in one house counting for less than two houses, and settle where a copy's worth meets the cost of its space.
- **Sharing.** Other users can be given an anchor to read or write, friends can hold your data encrypted, and a capability lets whoever holds it read one sealed tree.
- **The public network.** What you make public is served to IPFS over the Amino DHT, Bitswap and an HTTP gateway. Everything else is private, and is answered for as if it were missing.
- **Machines.** A shell on any of your machines, and tunnels to their ports, through the mesh.

## Getting started

It needs Rust to build, and FUSE (`fusermount3`) to mount.

```sh
cargo install --path .

mkdir ~/soup && hk mount ~/soup             # until interrupted
```

Then, in another terminal:

```sh
mkdir ~/soup/notes                          # a folder at the top is an anchor, with a history
echo "hello" > ~/soup/notes/today.md
sleep 2                                     # it's committed once it's been quiet a second

hk tag add diary,short ~/soup/notes/today.md
ls ~/soup/tags/diary,short/                 # what has both tags
hk note ~/soup/notes/today.md "the first one"
hk find first                               # by what's said of it
ls ~/soup/notes/today.md@@/                 # each version there's been
```

`hk add <path>` imports what's elsewhere and prints its CID, and `hk get <cid> -o <path>` writes it back out.

To put a second machine in the mesh:

```sh
hk node id                                  # on the new machine: prints its peer ID
hk node invite <peer-id>                    # on the first: prints a ticket, to be kept secret
hk node join <ticket>                       # on the new machine
hk node run                                 # on both, or as a service: see `hk node service`
```

The first invite makes you a user, under a passphrase it asks for. Keep the passphrase: with it, and either a backup (`hk dag export --claims --sealed-root`) or a friend holding your vault, you can come back after losing every machine. The recovery code it prints is for replacing your root key: write it down, and keep it off these machines.

The repo is `~/.holokeep` unless `--repo` or `HOLOKEEP_REPO` says otherwise, and `hk config show` lists all there is to set.

## Vision

- **Short-term**: Treat my data like a tiny data lake without having to know "where" anything is and without ever having to configure replication or redundancy. From any node in the network, all files are accessible even if they don't "live" with that node. I just add 5 computers to my network and they automatically figure out which hard drives get which blobs to keep enough copies of everything. It needs to be robust to changing network topologies so I can keep my laptop as part of it even as it connects and disconnects. Compare this to other distributed filesystems like Ceph where nodes are expected to be always-on and NFS where data lives in one server.
- **Mid-term**: Imports act as a local cache of external data repositories and applications to eventually support the long-term vision where those applications provide the blocks directly without needing an import step.
- **Long-term**: Re-imagine the internet as one enormous global filesystem that everyone is a part of. Personal files are invisible to everyone unless shared, and there's a shift in applications from storing user data in proprietary servers to storing data within the user's own data sectors with BAT-style permissions. Compare this to DNS/HTTP: DNS decentralizes authority over *names*, data soup decentralizes authority over *state*.

Hardware becomes like a hermit crab's shell: discard the old, move into the new, renovate, and grow into it. Adding a machine to a mesh makes it yours; it receives your identity.

### Use cases

- Personal archive
- Stochastic replication
- Social data sharing
- Distributed application hosting
- General transport via anchor mounts: mount arbitrary RPC servers on anchors to be serviced by nodes, à la 9P. This could let you access a node's local filesystem and facilities through the DAG.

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
- **No silent loss.** A block is only collected under the [retention](docs/design.md#retention) rules, never because of where it happens to be stored.
- **Round-trip fidelity.** Whatever bytes go in come back out exactly, however a blockstore chooses to represent them.
- **Ecosystem compatibility.** Holokeep produces and accepts standard CIDs and IPLD blocks; the public IPFS network is a subset of the repository.

### Defaults

What happens unless configured otherwise.

- **Private and user-owned.** Imported blocks are private and never announced publicly unless shared.
- **Replicated.** Objects are replicated within the private mesh, settling at about 2 copies by default: more where space is spare, fewer where it's short.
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

## What's next

1. **A private mesh replicating file archives.** This works, and is in daily use.
2. **Mutability and local indexing**, to match Perkeep. Anchors, tags, attributes and search work. Deleting something at once everywhere, and richer queries, don't exist yet.
3. **Social networking**: sharing with friends, and per-user data in place of websites' databases. Sharing anchors, vaults and capabilities work. Groups, and documents several people write to, don't exist yet.
4. **Abstract transport**: servers mounted on anchors, as in Plan 9. Serving over 9P, shells and tunnels work between your own machines.

The [roadmap](docs/roadmap.md) has each piece.

## Development

```sh
cargo build --release               # target/release/hk
```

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

The [wiki](docs/wiki/Data%20Soup.md) is kept in the soup itself, at `~/soup/wiki`, and `docs/wiki` is a snapshot of it made by `scripts/snapshot-wiki.sh`. Edit it in the soup, not in `docs/`. Most modules of `src/` say at the top what they're for.
