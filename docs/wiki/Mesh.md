A **mesh** is a set of nodes that copy and serve each other's blocks. (A
*node* is a machine running Holokeep, and a *block* is a piece of stored
data named by its hash.) There are two kinds of mesh:

- a **private** mesh consists of machines serving one or more users;
- a **protected** mesh consists of the holders of a vault (see
  [[Protected Meshes]]).

A user's blocks only go to the machines that host that user (see
[[#Users sharing a mesh]]).

`hk node run` starts the **daemon**, the long-running process that takes
part in the mesh. It runs the mesh networking on a single thread, which also
holds the catalog's database (the node's index). Other `hk` commands ask the
daemon, over a Unix socket in the repo, for anything that needs the network.

An install puts a new `hk` where the old one was, but a daemon or mount
started before it goes on running the old one. `hk node version` prints this
build's version, then lists the daemon and each mount running for the repo,
saying whether it runs this same build, another build (with its path), or a
build that has been replaced since it started and so needs restarting. It
finds them in `/proc` rather than asking them, so it works even for a daemon
too old to answer. Any other `hk` command running for the repo, such as a long
`hk add`, is listed too.

`hk node activity` says what each of them is doing now, for when something seems
stuck:

- **The database**: who is writing to it, and how much of its WAL (the
  write-ahead log) hasn't been copied into it yet. `SQLite` locks bytes of the
  `blocks.db-shm` file: byte 120 to write, 121 to checkpoint, 123 to 127 to read a
  snapshot, and 128 while the database is open at all. `/proc/locks` says which
  process holds each.
- **Each process, as `/proc` shows it**: its threads, and whether each is
  running, waiting, or waiting on the disk (and in which kernel function). Also how
  much of one core it used, and how much it read from and wrote to the disk, over
  one second. Then the repo's files it has open (a file in a work directory is one
  it's committing).
- **What each one says it's doing**: a node or mount says so in
  `<repo>/doing/<pid>`, written at most once a second when it changes. That covers
  each task underway and for how long: committing an anchor, fetching through the
  node, answering a client, auditing and trimming. It also counts each task that
  found the database busy, and says when that last happened. Builds before 0.5.7
  say nothing there, but `/proc` shows them all the same.

What's waited for shows in each process's log too (since 0.22.17), for what held
it up is gone by the time anyone looks:

- A task that took a second or more: `committing <anchor> took 11265 ms`.
  Auditing and trimming, and looking for what's lost, also say how long each of their
  steps took that was a tenth of the whole or more (since 0.22.23): `auditing and
  trimming's steps took 1319 ms: the least used 800 ms, trimming 400 ms`.
- Requests of the mount's that each took 50 ms or more, once a minute if there were
  any (since 0.22.20): thousands each a little slow, as a big folder's listing makes,
  are as long a wait as one very slow, but none would be logged alone. Looking up,
  listing, opening and reading attributes are counted, by kind, with the slowest and
  what it was of: `1004 requests of the mount's took over 50 ms each, 81240 ms in all:
  1004 lookup (81240 ms), the slowest lookup of Alien.md in anchors/bafy…/, 310 ms`.
- A wait for the database's write lock, once it's gone on 100 ms, while it's
  still waited on: by the thread waiting, with who holds the lock (from
  `/proc/locks`) and what that process says it's doing: `fuser-3 has waited 100 ms
  for the database, held by hk (pid 637343), doing: auditing and trimming (1 s)`.
  One given up on says so: `fuser-3 gave up on the database after 10000 ms`.
- A transaction that waited 100 ms or more to begin also says how long in all,
  with what the repo's other processes last said they were doing, which is at most
  a second old: `committer waited 450 ms for the database's write lock, the others
  doing: pid 637343: auditing and trimming (1 s)`.
- A wait of 100 ms or more for the mount's own write lock, which whatever changes
  anything through the mount holds, by the thread that waited, with the thread
  holding it and for how long by then: `fuser-3 waited 450 ms for the mount's write
  lock, held by committer for 2000 ms by then`. A hold of a second or more is
  logged as it ends: `committer held the mount's write lock 11265 ms`.

## Transport

Members communicate using libp2p (a peer-to-peer networking library), over
TCP or over [[#QUIC]]. Over TCP, it's in these layers:

1. **pnet**: libp2p's private network layer. It uses a pre-shared key (in
   Kubo's `swarm.key` format), the *swarm key*, and applies it before
   anything else is said. A machine without the key can't communicate with
   the mesh at all.
2. **noise**, which authenticates each side using the node's ed25519 key.
3. **yamux**, which carries many streams over one connection (multiplexing).

Members can also listen for [[#Clients|clients]] (devices that visit without
being members) on a separate port. Connections there skip pnet, because
clients don't have the key. They're over TCP only.

The libp2p behaviours (protocol modules) in use are identify, ping, mDNS
(discovery on the local network), Kademlia (a distributed hash table for
finding peers) under the name `/holokeep/kad/1.0.0` (which keeps it separate
from Amino's, the public IPFS network's), circuit relay v2 and DCUtR (both
described below), and the request-response protocols listed below.

### QUIC

QUIC is a transport over UDP, with its own encryption and its own way of carrying
many streams at once, so it replaces noise and yamux. A member listens for it at
the same address and port number as TCP (UDP port 4011 by default). If it can't,
it says so and uses TCP alone.

QUIC drops a packet that was altered on the way, and sends it again. Over TCP, an
altered packet that gets past TCP's own weak checksum can't be decrypted, and the
whole connection has to end. Some routers alter packets, and a large upload
through one may never finish over TCP.

pnet encrypts a stream, so it can't be used under QUIC, which sends packets.
Instead, each side proves that it holds the swarm key before the connection can be
used for anything:

1. The member that dialled opens the first stream and sends 32 random bytes and a
   proof.
2. The member that was dialled checks the proof. Only if it's right does it answer,
   with a proof of its own over the same random bytes.
3. The member that dialled checks that.

A proof is an HMAC-SHA256 under the swarm key, covering which side it's from, the
random bytes, and both peer IDs. QUIC's handshake has already proved the peer IDs,
so a proof is of no use to anyone it's passed on to. If a proof is wrong, or takes
longer than 20 seconds, the connection is closed.

This protects less than pnet does in one way: a machine without the swarm key can
complete QUIC's own handshake, and so learns the node's peer ID and that the node
is running. It learns nothing else.

Which of the two is used depends on where the other member is:

- **On a private network**, such as at home, QUIC is dialled a second after TCP, so
  it's only used if the member can't be reached over TCP by then. If both connect
  anyway, the QUIC connection is dropped. While a node is busy, the operating system goes on receiving TCP for it, but
  drops UDP packets once a small buffer is full. A member reached over QUIC alone,
  as one dialled before it listened over TCP too, is dialled over TCP again while
  it is, as an unconnected member is, with the same waits between failed dials,
  so TCP takes over once it's there (since 0.23.17; before, nothing dialled it
  again and it stayed on QUIC). A member listening over QUIC alone has no TCP
  address to dial, and stays on QUIC.
- **Anywhere else**, both are dialled at once and the first to connect is used.
  That's usually QUIC, which takes fewer round trips to connect.

`hk node peers` shows `connected over QUIC` for a member reached that way. Older
builds, before 0.10.1, only use TCP, and still connect.

## Relays

Some members can't connect to each other directly, for example a laptop away
from home and a desktop at home, each behind a NAT (a router that blocks
incoming connections). Such members connect through a third member that both
can reach and that is willing to **relay** their traffic, such as a server
with a public address. A member does this when its [[Configuration]] has
`relay = true`. Relaying doesn't route anything at the IP level. Only the
mesh's own traffic travels this way, and only between the members that need
it.

- Every member holds a *reservation* (a registered slot) on each relay it's
  connected to, and listens for connections through it. `hk node status`
  reports this as `reachable through`.
- When a member can't otherwise reach another, it dials it at the addresses
  where it was last seen and through every relay at the same time, so that
  whichever works first is used. A member that was found on the local
  network, or that can be reached where it listens, is dialled directly as
  usual.
- A relayed connection (a *circuit*) runs pnet, noise and yamux end to end
  across the relay. So the relay can see how much data passes and when, but
  none of its content. The relay is itself a member: it has the swarm key and
  only accepts members. So it only relays for members, and only to members
  that would accept them directly.
- Once two members are connected through a relay, they try to *hole punch*,
  that is, to establish a direct connection through their NATs (using
  DCUtR), and they keep dialling each other directly. As soon as they have a
  direct connection, the circuit is dropped. Until then, `hk node peers`
  shows `connected through a relay`.
- A relay carries traffic for as long, and in whatever amount, members want.
  libp2p's default limits allow only a few minutes and some kilobytes, which
  is enough for hole punching and nothing more.

### Setting up a relay

Use a server with a public address.

1. Run `hk node id` on the server, then `hk node invite <id>` on a member,
   then `hk node join <ticket>` back on the server.
2. Set `relay = true` in the server's `config.toml`, open port 4011 for both TCP
   and UDP, and run `hk node run`. On a server, also run `loginctl enable-linger`
   as the user whose service it is: without it, systemd stops the node whenever
   that user logs out.
3. On any member, run
   `hk node reach <id> /ip4/<its address>/tcp/4011` (or
   `/dns4/<its name>/tcp/4011`). The relay can't dial members that are behind
   NATs, so it can't tell them where it is. This command tells them on its
   behalf: the member where you run it dials the relay, and passes the
   address on to the members it's connected to, which pass it on to theirs.

A member that's offline when you do step 3 learns the address once it
connects to a member that knows it. So either run the command while the
members are connected to each other, or run it on each of them.

Hole punching is tried over both TCP and QUIC. QUIC works with more kinds of NAT.
Where both fail, the relay carries the traffic.

## Joining

All nodes in a mesh share the swarm key. Each node also keeps its own list of
the members it accepts, so one machine can be shut out without changing the
key. Members exchange these lists (**rosters**) whenever they connect, so a
machine invited by one member is accepted by all.

The main mesh's first invite creates [[Grants|grants]] (signed permission
claims). Once a mesh has grants, its members are exactly the machines that
have been given the `/mesh/machine` permission, and rosters are only heeded
for those machines.

To add a machine:

1. On the new machine, `hk node id` prints its peer ID (its public key).
2. On a member, `hk node invite <id>` prints a **ticket** (described below).
3. On the new machine, `hk node join <ticket>`.

A daemon may already be running on its own when its repo's first invite
creates a mesh. It then joins that mesh without needing a restart, and the
invite reads the addresses it's listening on, so the ticket says where to
find it.

### Tickets

A ticket is a dag-cbor value, encoded as text in lower-case base32 with a
multibase prefix. It has these fields:

| Key | Value |
|---|---|
| `inviter` | bytes: the inviter's peer ID |
| `key` | string: the swarm key in `swarm.key` text form (never present in a client's ticket) |
| `client` | `true` in a ticket for a [[#Clients|client]] (omitted otherwise) |
| `members` | list of `[peer ID bytes, [multiaddr bytes…]]`, where a multiaddr is a libp2p network address. In a client's ticket, these are the inviter and the other members serving the user, with the addresses where each listens for clients |
| `user` | link: the user's root key (present when the mesh has a user) |
| `blocks` | list of bytes: every certificate and revocation, including the joiner's, plus the sealed (encrypted) root key together with what keeps it (not in a client's ticket) |
| `protected` | `true` for a protected mesh (omitted otherwise) |
| `sealed` | list of bytes: a vault's sealed blocks, for recovery |
| `held` | list of links: the vault's manifests, for recovery |
| `mesh` | link: the mesh's first grant (present when the mesh has grants) |
| `grants` | list of bytes: every grant, along with what makes each one count (see [[Grants#Sharing grants]]) |

The keys are stored as files next to the catalog (`node.key`, `swarm.key`),
not as rows inside it, because the database is a volume that another node may
open.

A repo that isn't in any mesh still runs a daemon on its own. It uses a
temporary swarm key and neither listens nor dials, but it still watches files
that were imported in place and still collects unkept data.

**Several meshes.** A node may belong to several meshes. Each has its own
swarm key, members and daemon (`--mesh <name>`, with files in
`meshes/<name>/`). A daemon only hears about, stores and serves the data of
the accounts its mesh serves: the repo owner's account and, for the main
mesh, any other accounts joined to it.

## Users sharing a mesh

The main mesh's daemon serves the repo owner's account, plus any other
account that has joined it. Each of those accounts is a user sharing the
machine, and they're listed in the table `mesh_accounts`. Each has its own
device key in `accounts/`, and a user whose root key certifies that device
key.

- `hk node invite <peer> --account <uid>` on the main mesh makes the node
  serve that account too (first making it a user, by asking for that user's
  passphrase, if it doesn't have one yet), and certifies the joining machine
  as that user's device.
- `hk node join <ticket> --account <uid>` makes that local account a device
  of the ticket's user, served by the main mesh.
- `<uid>` may be the ID of a user of the host machine, or an unused number for
  a user that this machine hosts who has no login on it. In the latter case,
  `hk node id --account <uid>` prints the key the machine would use to act for
  them, to pass as an invite's `--device`.

### Hosting

A machine **hosts** a user when it holds a device key that acts for that
user. Whenever two machines connect, and whenever the set of users a machine
hosts changes, each tells the other which users it hosts
(`/holokeep/hosts/1.0.0`). For each served account that has a user, it sends
the user's key, the device key it uses to act for the user, and that device
key's signature over the machine's peer ID:

```
sig = ed25519(device, "holokeep hosts\x00" || peer ID bytes)
```

A machine accepts that another machine hosts a user only if:

- the signature is valid;
- the receiving machine has the user's certificate for the device, and the
  device isn't revoked; and
- if the mesh has grants, the user holds the `/mesh/user` permission.

A machine can check this even for users it doesn't serve itself, because
every user's certificates and revocations are distributed along with the
grants (see [[Grants#Sharing grants]]). So a machine can't claim to host a
user without having one of that user's device keys. For a user that the other
machine doesn't serve, it only receives what's shared with that user (see
**Guests** below).

Each machine stores what it was told, and re-evaluates it whenever the grants
change. This is needed because the grants that make someone a user of the mesh
travel separately and may arrive later. A user that a machine heard about
before the grants arrived is accepted as hosted once they do.

### Serving

Every request about blocks includes a field `user`: the CID of the key of the
user whose blocks the request concerns. The machine answering looks at its
data as its account for that user, and only if the asking machine hosts that
user. Otherwise it answers as though it had none of the blocks. Audits
(checks that copies still exist), trims (dropping surplus copies) and fetches
run separately for each account served, among the members that host its user.
A machine asks nothing of a member until that member has replied to the
machine's current list of hosted users.

An account with no user yet, such as a vault's account, acts on behalf of its
device key, and its blocks may go to any member, as was the case before users
existed. A machine running an older build doesn't answer `hosts`. It's
assumed to host the user of the answering daemon's own account, and its
requests, which don't name a user, are treated as being about that account.

### Guests

Users can share data with each other. A user's **view** of an anchor (a name
with a changing value) is that user's version of it, and
[[Grants#Grants on anchors|grants on anchors]] control who else may read or
write it. Suppose a user hosted by a member shares a view with a user that
this machine serves, in either direction (one may read or write the other's).
The first user is then a **guest** of this machine. Whatever is shared between
the two travels to and from the guest's member, whether or not that member
hosts this machine's user. This is true even when both users are served on the
same machine, because what one user has intended for another is otherwise
hidden from the other's account. A guest is served nothing else.

- **What's shared with a guest:**
  - the sets that count in views of anchors the guest may read, and the sets
    themselves along with everything they reach;
  - the sets made for the guest's own views, and what those reach;
  - tombs (retractions) of sets on anchors the guest may read; and
  - the signatures of all of these.
- **Asking as a guest.** Suppose a request names a user that this machine
  doesn't serve, and comes from a member that hosts that user. The machine
  answers with what's shared with that user, and reports no copies (`copies`
  is empty). So a guest's machine is never counted as holding a user's
  blocks.
- **Noticing a guest.** A *notice* tells a member about blocks. Each machine
  sends every member notices of the claims shared with each guest that the
  member hosts, marked `guest: true`. It sends those it hasn't yet sent and
  had answered. It sends them again only when the grants change, when the
  member reconnects, or if the member couldn't place them (explained under
  [[#Backrefs (`notices`)]]). Since there's nothing on the member's side for these
  claims to link to, the member asks for every noticed claim it lacks. From a
  push (sending blocks) marked `guest`, it accepts only claims. Whether the
  claims count is determined, as everywhere, by the claims on the receiving
  side.
- **Fetching as a guest.** A fetch for an account asks the members hosting
  its user first, and then the members hosting its guests. Suppose a guest's
  machine pushes a `set` made for the view of a user served here. That set now
  defines the user's view. So the value it sets is fetched for that user
  immediately, from the guest's machine if necessary, and kept as the user's
  own.

The result is that a reader can see a view of an anchor on a machine that
doesn't host its owner, with the mount fetching from the owner's machines as
files are read. And what a writer sets for the view reaches every one of the
owner's machines.

`hk node peers` lists, for each connected member, the local accounts whose
users it hosts, and finally the member's name (see [[Claims#Names]]), or `-`
if it has none.

## Clients

A **client** is a user's device that isn't a machine of the mesh, such as a
laptop that only visits, or an agent running somewhere that the mesh doesn't
trust with everyone's unencrypted data. A client keeps its own repo, which
serves as a cache. It connects to a member, which serves it as its user and
serves it for no one else. A client isn't a member: it doesn't have the swarm
key, it stores only its own user's data, and the mesh doesn't rely on it for
anything.

To add a client:

1. In the client's repo, `hk node id` prints its peer ID, which is its device
   key.
2. On a member, `hk node invite <id> --client [--account <uid>]` certifies
   the client as a device of the account's user (asking for the user's
   passphrase), records it as accepted (in the table `mesh_clients`), and
   prints a ticket for it.
3. In the client's repo, `hk node join <ticket>` makes it a device of the
   user and a client of that member (recorded in `mesh_client_of`).
4. On the member, `hk node run --clients [<addr>]` listens for clients (on
   port 4012 by default). On the client, `hk node run` connects.

### Several members

In a mesh with [[Grants|grants]], the invite also gives the client's device
the `/mesh/client` permission. Every member that serves the client's user
then accepts it, because the grants say so, no matter which member invited it.
The record of clients that a particular member was told about only matters in
a mesh without grants.

Members tell each other, in their rosters (`clients`), where they listen for
clients. So a client's ticket lists every member serving the user that listens
for clients. When a client connects, the member tells it where the other
members serving its user listen, and nothing else. A client that keeps a repo
connects to all of them; a thin client (below) connects to whichever answers
first. A client is only cut off when all of those members are unavailable.

### The gate

A member listens for clients on a separate port without pnet, so anyone who
can reach that port can open a connection, but only clients' keys are let in.
Noise authenticates a client by its device key (its peer ID). The member only
admits clients it has been told about whose devices are still certified and
not revoked, and whose user the mesh recognizes. Clients are admitted only on
the clients' port, and members only on the members' port, so neither can pass
as the other.

How a client is removed depends on how it was added:

- A client that was given `/mesh/client` is shut out by every member once the
  permission is removed (`hk node grant rm <id> /mesh/client`).
  `hk node forget` refuses to remove such a client, just as it does for a
  machine.
- A client admitted without grants is removed with `hk node forget <id>`, and
  shut out immediately.
- A client whose device is revoked is shut out as soon as the revocation
  reaches each member.

### Once connected

A connected client is treated like a machine that hosts only its own user. It
announces this over `hosts`, signing the member's peer ID with its device
key, and everything concerning blocks then works as for a member hosting that
user:

- The client's reads are fetches from the member. If the member lacks some of
  the user's data, it fetches it from the user's other machines, so it has it
  when the client asks again.
- The member accepts what the client says as coming from its user.
- The client's audits copy what it adds to the member, and its own copy
  counts for nothing. So a block is considered short of copies until a member
  holds it, whatever risks the two copies share (so even a sandbox running on
  the member's own disk hands its work over). After that the client's part is
  done, and the member's audits take care of the rest.
- It's a guest's machine like any other, so what other users share with its
  user is readable on it.

However, nothing is asked of a client that would be asked of a member:

- No copies are sent to it for the sake of durability, and any copies it
  holds don't count. So the member's audits and trims leave it out, and its
  *sightings* (its reports of which copies exist) aren't believed.
- It isn't told about other members, its roster is ignored, and it takes no
  part in mDNS or Kademlia.
- Garbage collection doesn't ask it, or wait for it.

A client doesn't search for lost blocks, since its copies are only a cache. It
finds its members at the addresses given in its ticket and their rosters, and
afterwards at wherever each member says it listens on the port the client
connected to.

On the member, `hk node peers` lists each client, whether it's connected,
`client`, the account it acts for, and its name. On the client,
`hk node status` says whose client it is.

### Thin clients

A **thin client** has no repo of its own, only a directory holding its key and
the ticket it joined with. It's meant for a sandbox with no disk to keep a
repo on. Every `hk` command run with that directory as `--repo` connects to
the member, does its work there, and disconnects. Nothing is kept between
commands.

A thin client is admitted like any client. To set one up:

1. Run `hk node id` in the directory.
2. Run `hk node invite <id> --client` on the member.
3. Run `hk node join --thin <ticket>` in the directory. Running it again with
   a newer ticket from the same member tells it where that member listens now.

What a thin client can do:

- **Reading** (`hk cat`, `hk get`, `hk block get`) asks the member over the
  `blocks` protocol, as any client's reads do, and every block is verified
  against its CID. If the member lacks some of the user's data, it fetches it
  from the user's other machines, and the thin client keeps asking for a
  while (up to 30 s) rather than failing immediately. It reads up to 16 blocks
  ahead, so a file arrives a few blocks at a time without filling the
  sandbox's memory.
- **Writing** (`hk add`) imports the file on the client, as anywhere, and
  pushes the blocks to the member over `push`, a few megabytes at a time. The
  member holds them for the client's account. The client then keeps the root
  (unless `--no-keep` is given). If the member refuses blocks, because it's
  short of space or the account's quota is used up, the command fails.
- **Saying** (`hk keep`, `hk tag`, `hk anchor new/set/show/root`,
  `hk whoami`) sends the command to the member over the `ask` protocol. The
  member carries it out as the client's account, signing with that account's
  key on the member, as it does for host users sharing a repo
  (`hk node run --shared`). The commands are the same ones, in
  `src/account.rs`. If a keep or an anchor set refers to a DAG that isn't
  entirely on the member, the command waits while the member fetches it, and
  then replies.

Only clients may use `ask`; a member refuses it from anyone else. What a thin
client says is signed with its account's key on the member, not with the
client's device key. So revoking the device shuts it out but leaves what it
said in place, as for any account. A thin client can't mount the soup, or do
anything else that requires a repo. A client that keeps a repo as a cache can.

### Visitors

A **visitor** is a key from outside the mesh, belonging to no user of it, that
a user shares a view of an anchor with: for example a friend who doesn't run a
mesh, or an agent trusted with one folder. What the visitor may read is
determined by the owner's grants on their views, as for any user they share
with (see [[Grants#Visitors]]). So access is granted, passed on by holders of
`/anchor/grant`, and withdrawn like any other share, and every machine arrives
at the same answer.

To add a visitor:

1. In a directory belonging to the visitor, `hk node id` prints its key.
2. On one of the owner's machines, run
   `hk anchor share <anchor> <peer> read`. Add `write` too if the visitor
   should be able to set the anchor, and `grant` if it should be able to pass
   the access on. Use an option such as `--for 7d` to limit how long it lasts
   (see [[Grants#Expiry]]).
3. `hk node invite <peer> --visitor [--account <uid>]` prints a ticket saying
   where the members serving the owner listen for clients. Nothing is
   certified.
4. In the visitor's directory, `hk node join --thin <ticket>`. From then on it
   works as a [[#Thin clients|thin client]].

A member that serves the owner, and recognizes them, admits on its client port
every key that the owner's shares say may read, unless that key belongs to a
member or a client. A visitor reads as a guest of what's shared with its key,
and can reach nothing else:

- `blocks` only answers for blocks that the shared views reach (`hk cat`,
  `hk get`).
- `ask` only answers:
  - `whoami`;
  - `shared` (the views shared with the visitor, `hk anchor shared`, shown as
    `<view> <owner> <commands>`);
  - `anchor show <view>`; and
  - the queries needed for the visitor to make a set or grant of its own:
    `anchor heads <view>` (each head's CID and time), `grant heads` (the
    mesh's), `anchor latest <view> <key>` (a key's sets that still stand, in
    order to take its write access away), and `signed` (the visitor's last
    signature there).

**Writing as a visitor.** A visitor allowed to write a view signs with its own
key, since no member may sign on its behalf. `hk add` pushes the blocks without
keeping them, and `hk anchor set <view> <cid>` signs a set with the visitor's
own key, following the view's heads and its own last signature, and pushes
both.

The member holds what a visitor pushes on behalf of the owner it was pushed
for, provided the member serves that owner and the visitor may write one of
their views. The only claims it accepts are sets and their signatures. These
count in the owner's view as the grants dictate, on that member and on every
machine they reach. The member rejects anything else that's pushed, and
`hk anchor set` checks that the set counts before reporting success.

**Passing access on.** A visitor allowed to pass a view on (`/anchor/grant`)
likewise acts as itself: `hk anchor share <view> <peer> read` (or `unshare`)
signs a grant with the visitor's own key, following the mesh's latest grants,
and pushes it. The member accepts grants on anchors from a visitor that may
grant on a view of the user it's pushing for. It then recalculates the grants
and tells every member, so a visitor admitted this way is admitted everywhere
the owner is served. A visitor's ticket names no one and certifies nothing, so
running `hk node invite <peer> --visitor` on a visitor prints one of its own,
for the friend to join with.

**Everything else is refused.** Anything else a visitor sends is dropped
without a reply: notices, adverts, rosters, hosts, grants and identify. It's
told nothing it didn't ask for: no roster, hosts or grants, and no notices.
It takes no part in audits, trims or collection. When it's unshared, each
member shuts it out as soon as the grant arrives. Kademlia and identify still
answer a visitor as they would on any connection, so it may learn where
members listen, although the lack of the swarm key keeps those addresses
closed to it.

When a share expires, each member shuts the visitor out within 10 s of the
expiry time, by that member's own clock, unless some other share still admits
it.

`hk node peers` lists visitors as `<peer> <state> visitor -`, and
`hk node status` says how many are connected.

## Connections

- A daemon dials the members when it starts.
- If a member can't be reached, the daemon dials again 2 s later, and then
  doubles the delay each time, up to at most a minute. So a member that was
  restarting (as an inviter does when it joins a mesh) is reached within
  seconds, while a member that's offline is tried once a minute. A successful
  connection, or a dropped one, resets the delay to 2 s.
- A member is dialled first at the address it was last reached at, when this
  node dialled it, alone; if that hasn't connected by its next dial, 2 s
  later, it's dialled at every address it's known at, at once, the first to
  connect kept (since 0.23.18). Dialled everywhere at once, the dials given
  up on had sometimes already connected at the other end over QUIC, which
  then saw them closed, and if that was its only connection, the member come
  and go. Where each member was last reached is kept in the repo, so it holds
  across restarts.
- A member dials from the same port it listens on. That way, the address that
  the other side sees can be dialled back. However, if two members dial each
  other this way at the same moment, TCP merges the two attempts into a single
  connection, in which both ends start the handshake as the dialling side, and
  both fail. So when a dial from the listening port fails, it's immediately
  retried from a separate port.
- A fetch that currently has no member to ask waits if a connection is being
  established, instead of concluding there's no one, which matters just after
  startup.
- Every connection is pinged every 10 s, and closed if a ping fails. So a peer
  that went to sleep or changed networks isn't treated as connected over a dead
  link; it's dialled again instead.
- Every connection counts the bytes sent and received over its streams
  (since 0.24.11), by peer and by what carried them: QUIC, TCP or a relay.
  `hk node status` gives a `traffic` line for the total since the daemon
  started, with what a day of it would come to once it has run an hour, and
  one for each peer and carrier, the most sent first. It's what the node's
  protocols said and heard, so encryption, packet headers and whatever is
  sent again aren't in it, and what a relay passes between two others counts
  once for each. Writes to a volume reached over the network, such as
  through rclone, aren't in it either: those are the mount's traffic.
  miny, on 2 TB of transfer a month, is why.

A daemon never stalls because another program, such as a large `hk add`, is
writing to its database. It waits a second, so that its network connections
stay alive, and then tries again on a later tick of its timer (see
[[Storage#Transactions]]).

## Protocols

All of these protocols use libp2p's request-response mechanism with the
**CBOR codec** (via the serde serialization library). In this encoding,
structures are maps keyed by field name, tuples are arrays, and `bytes` below
means a CBOR byte string.

Some notation used in the table:

- A **key** is the bytes of a multihash. A **CID** is a CID in binary form.
- A **replica** is `{label: bytes, risks: [string]}`: it describes one copy of
  a block, giving the volume it's on (by the volume's random label) and what
  that volume is at risk from (see [[Replication and Retention]]).
- An **offer** is
  `{risks: [string], free: uint | null, fill?: {stored: uint, capacity: uint}}`.
  It describes the member's volume where space costs least: `free` is the room
  there, and `fill` says how full it is, which determines how costly space is to
  the member (see [[Replication as a Balance#Choosing a volume]]). Older builds
  omit `fill`.
- `user?` stands for the optional field `user: CID`: the key of the user whose
  blocks the request concerns. Older builds omit it (see
  [[#Users sharing a mesh]]).
- `guest?` stands for the optional field `guest: true`, sent by a machine
  that doesn't host the user, about data shared with that user. It's omitted
  otherwise.

| Protocol | Request | Response | Purpose |
|---|---|---|---|
| `/holokeep/members/1.0.0` | `{members: [[peer, [addr]]], clients?: [[peer, [addr]]]}` | same | Exchange rosters, including where members listen for clients. |
| `/holokeep/hosts/1.0.0` | `{hosts: [{user: CID, device: CID, sig: bytes}]}` | same | Say which users each side hosts. |
| `/holokeep/grants/1.0.0` | `{mesh: CID, have: [CID]}` | `{blocks: [[CID, data]]}` | Share grants (see [[Grants#Sharing grants]]). |
| `/holokeep/blocks/1.0.0` | `{want: [key], user?}` | `{blocks: [[CID, data]], missing: [key], copies: [[replica]]}` | Fetch blocks. |
| `/holokeep/adverts/1.0.0` | `{blocks: [[key, [replica]]], user?, unplaced?, said?: [bytes]}` | `{held: [[key, [replica]]], offer: offer \| null, otherwise?: [key]}` | "These may be under-replicated"; with `unplaced`, "what links to these?"; or with `said`, "have you heard the same of these?" |
| `/holokeep/push/1.0.0` | `{blocks: [[CID, data]], copies: [[replica]], user?, guest?}` | `{kept: [[key, [replica]]]}` | Send copies to keep, or claims shared with a guest. |
| `/holokeep/notices/1.0.0` | `{blocks: [[CID, [key]]], user?, guest?}` | `{want: [CID], unplaced?}` | Give notice of structure and what it links to, or of claims shared with a guest. |
| `/holokeep/trim/1.0.0` | `{keys: [key], user?}` | `{held: [[key, [replica]]], refused: [key]}` | "I mean to let go of these." |
| `/holokeep/dropped/1.0.0` | `{keys: [key]}` | `{}` | "I let go of these." |
| `/holokeep/condemn/1.0.0` | `{blocks: [key]}` | `{kept: [key]}` | "Does a keep of yours reach these?" |
| `/holokeep/ask/1.0.0` | `{words: [string]}` | `{lines: [string]}` | A [[#Thin clients\|thin client]]'s command, carried out as its account. |
| `/holokeep/clock/1.0.0` | `{}` | `{got: uint, sent: uint}` | "What's the time?" (see [[#Clocks]]). |
| `/holokeep/serve/1.0.0` | `{user?, session, anchor, service, message}` | `{message}` | A message in the 9P2000.L file protocol for an anchor that the peer serves, within a session; an empty message ends the session (see [[Servers#Across the mesh]]). |
| `/holokeep/ask-model/1.0.0` | `{request: bytes}` | `{answer: bytes \| null, why: string}` | A model asked for a job on a machine with none for the role: the request's JSON, answered with the answer's block, or why not (see [[Jobs#Asked through another machine]]). Asked and answered only between machines hosting the same user. |

A request or response may be up to 64 MiB. libp2p's CBOR codec allows only
1 MB per request and 10 MB per response by default. That was too small for
pushing whole 1 MiB chunks, which meant no member could copy them to another
until the limit was raised.

### Access (`blocks`)

A fetch walks a DAG (a graph of linked blocks) starting from its root. It reads
the blocks that are already here to find their links, and requests the missing
ones in batches of 64. Each key is requested from one member at a time, starting
with the nearest (since 0.12.2): the one with the shortest round trip, as
measured for [[#Clocks]], multiplied by one more than the number of blocks it's
already being asked for. So a single block is requested from a machine on the
same network before one across the internet, and a large DAG is spread over the
members in proportion to how near they are. A member that doesn't have a block lists it as `missing`, and the next member is asked.
A member that leaves a request unanswered, as when its connection has dropped,
isn't taken not to have what it was asked (since 0.22.8). Its blocks are asked of
another member; if no other has them, the fetch waits for it to be heard from
again (connected once more, or answering a ping), then asks it again. If it isn't
heard from within a minute, as long as a request is given, it's asked again
anyway. Left unanswered a second time, its blocks count as missing from it. Before,
one unanswered request was enough, so a laptop on a dropping connection, the only
machine with some blocks, made a read on another machine fail with "not found".
A response is limited to about 4 MiB; whatever doesn't fit is requested again.
Every block is verified against its CID before being stored, and what's fetched
is stored as a cached copy. A fetch can also request only specific named blocks
rather than their DAGs, which is how `hk mount` reads only what is actually
read.

A node handles what comes in one thing at a time, and `blocks` requests and
their answers go first: pushes, adverts, notices, trims and the rest wait in
the order they came, and are handled when nothing for `blocks` is waiting. So
fetching a file from a member waits only on what that member is handling at the
moment, not on a queue of copies it's taking in. A connection's own events (it
opening or closing) are handled only after everything that was already waiting,
since whatever came over the connection came after it opened. Requests on
different protocols come in no promised order anyway, and a `blocks` request
only reads (since 0.8.33).

### Backrefs (`notices`)

Members tell each other which blocks link to which, using the `notices`
protocol. This lets a member find out about new data linked to what it already
holds.

*Structure* means the blocks that describe how data is organized (UnixFS
nodes, IPLD, and claims, including dissolved claims). A node sends notices of
structure, along with the keys each block links to, to other members, in
batches of 256. It does this every 10 s, and also within 2 s of anything being
written to the catalog, whether by the daemon or by another process such as the
mount. It detects such writes because the catalog's latest generation number
changes (see [[Storage]]).

A block sent to a member, fetched or pushed as a copy, takes the
structure linking to it along: the folder it's in, the claims about it,
and the claims about those, such as their signatures. What's served to
each member is gathered for 250 ms, then noticed to it once, so a
folder read one file at a time is noticed once, not once per file.
What links to them is looked up for as many blocks at once as fit in
about 100 ms, at most 256, and the rest straight after, once what
members ask meanwhile has been answered (since 0.23.1), as the
trickle's batches are sized (see [[Replication and Retention]]). Each
block in these notices is sent with only the blocks it was reached
from, the ones the member just took, as what it links to; the blocks
aren't read. A signature can sign every claim one import made, hundreds
of thousands of them, and sending all of those for one file would make
the member check each one (since 0.8.32).

If such a notice, or a push of what the member asked for in answer to it, is
lost to a dropped connection, the structure is noticed again once the member's
back (since 0.12.1). That's remembered only while the node runs, so stopping it
at the wrong moment can still leave the member holding a block without knowing
what it's part of. After the 7-day grace
period the member can no longer tell that the block is the account's, so it
answers that it doesn't hold it, and nobody counts its copy. To repair this, each
node asks once a day, with its scan for
[[Replication and Retention#Lost blocks|lost blocks]], what links to the blocks it
holds that nothing it knows of keeps (since 0.11.2). It sends members an advert
naming them, with `unplaced: true`, and they answer with notices as above. It only
names blocks that the account itself put or had copied there. Older builds answer
it as an ordinary advert.

That doesn't cover a block the node does know to be kept, such as a file that's
in a folder but missing a tag. So nodes also **compare what's said** of the
blocks they hold (since 0.12.3). Once a minute, a node sends members an advert of
its next few blocks, as many as it takes to come round to all of them in a `ttl`.
Its `said` has 8 bytes for each block: the start of the SHA-256 of the
multihashes, in order, of the claims that stand on it. A member that holds a block
and works out a different 8 bytes names it in `otherwise`. Each of the two then
notices the other of the claims it has on that block, and takes what it lacks.
Where they agree, nothing more is sent. The member answers without `held` or an
offer, and doesn't note the copies that the advert names, so answering writes
nothing to disk (since 0.12.5).

Signatures, tombs, retracted claims and reports of lost blocks aren't counted in
those 8 bytes, as nodes collect them at different times. Reports and retracted
claims aren't noticed either, so a node isn't handed back what it has collected.
Tombs are, so a member that still counts a retracted claim hears that it was
retracted. Only claims are compared, not the folders a block is in. Older builds
ignore `said` and answer without `otherwise`.

A member then asks for what it lacks that links to something it holds, or to
something else it wants from the same notice. These rules stop that from
spreading everything everywhere:

- A `sign` claim is noticed through the claims it signs, not through its key or
  its `prev`.
- An identity block (one contained in its own CID) counts as held only if it's
  a dissolved claim held on this node.

A member may be unable to **place** a notice, because it doesn't yet know whose
data it is. It says so (`unplaced: true`) instead of answering that it wants
nothing. This happens, for instance, when a notice for a guest arrives before
the grants that make them a guest, since grants travel separately. The sender
doesn't treat the notice as answered, and sends it again at the next announce
round. Older builds never say this, and are assumed to be able to place
everything.

For each served account, a node keeps a **cursor** for every member that hosts
the account's user: a position in the catalog's generations (see
[[Storage]]). The cursor only advances once the member has answered, and has
answered every push of what it asked for too (since 0.12.1). It doesn't advance
for an unplaced answer, or if any of those pushes is lost, so a member that was
away or cut off hears about what it missed. The cursor for the daemon's own account is named by the member's peer
ID; for another account, `#` and the account's uid are appended.

When a block is sent to a member (by push, fetch or because it was wanted), the
structure that links to it is sent too. This goes one step only: what links to
what a member holds, not what links to that in turn.

A node takes in the claims it's sent however full it is. Claims are small, and
they say what links to what the node holds, which it tries to know about as far
as it can. So only a push's other blocks have to fit in its room and in the
account's quota. A keep sent to a full member that holds its target on a shared
volume would otherwise be refused, and the member's account would never be able
to read the target.

The protocols for durability (`adverts`, `push`), trimming (`trim`, `dropped`)
and garbage collection (`condemn`) are described in
[[Replication and Retention]].

### Clocks

Every 10 s, at each announce round, a member asks every other connected member
for the time, unless the previous request to it is still unanswered. Clients and
visitors aren't asked. As in NTP (the Network Time Protocol), the asker notes by
its own clock when it sent the request (`t1`) and when it received the answer
(`t4`). The other member reports by its clock when the request arrived (`got`,
`t2`) and when its answer left (`sent`, `t3`). All times are in microseconds
since the Unix epoch.

```
ahead = ((t2 - t1) + (t3 - t4)) / 2      how far ahead the member's clock is
trip  = (t4 - t1) - (t3 - t2)            the round trip, less the member's time answering
```

For each member, out of the last 8 measurements, the one with the shortest
`trip` is used, since it was delayed the least. The **mesh's clock** is the
median of the members' `ahead` values, counting this machine's own value as 0.
When this machine's clock drifts more than 2 s from the mesh's clock, or comes
back into agreement, the node records this in its log. `hk node clocks` lists
each member's `ahead` and `trip`, and `hk node status` shows the mesh's clock as
`clock`.

The mesh clock is advisory only: no decision depends on it. For example, whether
a grant has expired is still judged by each machine's own clock (see
[[Grants#Expiry]]).

## Forgetting members

How a machine is removed depends on whether the mesh has grants.

**With grants**, you remove a machine by removing its `/mesh/machine` permission
(`hk node grant rm <peer> /mesh/machine`). Every machine acts on this as the
grant reaches it. `hk node forget` refuses to remove a machine that the grants
say is a member.

**Without grants**, use `hk node forget <peer>`. It's meant for a member that's
gone for good, such as an old key of a node. A member that's away delays
[[Replication and Retention#Garbage collection|collection]] and
[[Replication and Retention#Lost blocks|lost reports]], and forgetting it ends
that delay:

- The member is no longer accepted.
- The copies it was believed to hold are no longer counted.
- Other members mentioning it are ignored (recorded in the table
  `mesh_forgotten`), so you need to run the command on each node.
- The command is refused while the peer is connected.
- Inviting the peer again lets it back in.
- Its key can still sign claims; `hk device revoke` stops that.

**Clients.** A member that a client connects to can forget that client
immediately, whether or not it's connected, and no longer accepts it.

Source: `src/net/node.rs`, `src/net/clock.rs`, `src/net/clients.rs`, `src/net/thin.rs`, `src/net/node/asks.rs`, `src/net/hosts.rs`, `src/net/grants.rs`, `src/net/mesh.rs`, `src/net/blocks.rs`, `src/net/structure.rs`, `src/net/daemon.rs`, `src/running.rs`.
