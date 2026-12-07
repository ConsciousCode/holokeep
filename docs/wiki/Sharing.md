This page is about how several users share machines and data. **Most of it is a design that
isn't implemented yet.** What exists today is described under
[[#What exists]], and everything else is planned. When a part is built, its description
moves to the page where it belongs, and this page links to it.

## The trust boundary

The machines of a [[Mesh|mesh]] (a group of machines sharing data) hold data unencrypted,
and anyone with root (administrator) access to any of them can read all of it. So the
**trust boundary** runs around a mesh's machines. The users inside it don't need to trust
each other, because the machines enforce what each user may do. Different meshes only
overlap where no trust is required: for example, a
[[Protected Meshes|protected mesh]] holds only encrypted data.

| Layer | What it is | Who trusts it | What decides access |
|---|---|---|---|
| machine | A mesh member, named by `node.key` (its peer ID), holding unencrypted data | Every user of the mesh | The swarm key (the mesh's network secret) and the roster (list of members) |
| user | A root key: a portion of the mesh with its own permissions | No one needs to: the machines enforce its limits | Roles and grants |
| device | A key that acts for one user, on a machine or on a client of a machine | Its user | The user's `device` certificate |

Inside the boundary, access is controlled by rules that the trusted machines enforce.
Across the boundary, access is controlled by *capabilities* (keys that grant access) and
encryption, because nothing on the other side enforces anything.

## What exists

### Several users on a machine and in a mesh

- **Accounts.** One repo (a node's storage) serves several users. Each is an account with a
  numeric user ID and a device key in `accounts/` (see [[Keys and Users#Accounts]]),
  belonging either to a user of the host computer or to a user with no login there. What an
  account can see is what counts for its user, plus the blocks it has. Another account's
  data is treated as nonexistent.
- **A mesh serves several users.** The main mesh's single daemon serves the owner's account
  and any other account joined to it. Machines tell each other which users they host,
  proving each with a device key's signature over the machine's peer ID, which is checked
  against the user's certificates. A user's blocks are only served, noticed (announced) and
  pushed to machines that host that user. Audits, trims and fetches run separately per user,
  among those machines (see [[Mesh#Users sharing a mesh]]).
- **A daemon's peer ID identifies its machine.** Every daemon of a repo uses `node.key` for
  libp2p (the networking library), whichever account it acts for.
- **The owner's device is the machine.** The owner's device key *is* `node.key`. So the
  owner's devices and the machines are the same keys, and an invite both certifies the
  joining machine as a device and gives it `/mesh/machine`.
- **Each other mesh acts for one account** (`--mesh <name>`), with its own swarm key,
  roster, port and daemon. These are protected meshes, and any meshes created that way
  before the main mesh could serve several accounts.

### Grants

- **Grants on the mesh.** The main mesh's machines and users are whatever its grants say.
  Grants (permission claims) form a history that starts with a first grant giving the
  founder `/`, meaning everything (see [[Grants]]). `/mesh/machine` makes a key a machine,
  `/mesh/user` makes it a user, `/mesh/grant` lets its holder give what they hold, and an
  operator holds `/mesh`. Removing a permission undoes whatever was done concurrently with
  the removal, with the senior operator winning, and what someone gave lapses if they lose
  the power to give it. Machines share grants when they connect.
- **Grants on anchors.** A user can let others read or write their view of an anchor (their
  version of a changing name), or let them pass that access on (see
  [[Grants#Grants on anchors]]).
  - A grant on an anchor concerns the view of whichever user it's judged from.
  - A view is an anchor of its own, `{"anchor": <nonce>, "of": <user>}` (see
    [[Anchors and Names#Views]]). A reader can show and mount it like any anchor,
    read-only unless allowed to write it. Mount points inside it also refer to the owner's
    views.
  - A set made for another user's view says so, in its `for` field. A grant removing write
    access names the sets that still stand, in `stands`.
  - Across machines, a user who shares a view with a user that some member hosts is a
    **guest** of that member (see [[Mesh#Users sharing a mesh]]). What's shared with the
    guest travels to and from that member, and nothing else does. So a reader can see a
    view on a machine that doesn't host its owner, and what a writer sets for it reaches all
    of the owner's machines.
  - Every user's certificates are distributed with the grants, so any machine can tell who
    signed what.

### Clients and visitors

- **Local clients.** With `hk node run --shared`, other users of the host computer send
  requests to the daemon over its socket, as their own accounts, adding and reading as a
  thin client does: their `hk` reads their files and passes the daemon blocks, so the
  daemon reads only what they can (see [[Keys and Users#Accounts]]).
- **Remote clients.** A device doesn't have to be a machine of the mesh. A **client** keeps
  its own repo as a cache, and connects to one member, on the port where that member listens
  for clients, without having the swarm key. It acts as its user and sees only what that user
  may see (see [[Mesh#Clients]]). Since it isn't a member, its copies don't count and it
  isn't told about members. An agent running on a machine outside the mesh (such as a hosted
  assistant) must be a client, never a member, because a member would hold everyone's
  unencrypted data.
- **Thin clients.** A thin client keeps no repo, only its key and ticket, for a sandbox
  without a disk. Each `hk` command reads, adds, keeps, tags or sets anchors through the
  member, which carries out each request as the client's account (see
  [[Mesh#Thin clients]]).
- **Clients in a mesh with grants.** There, a client belongs to the mesh, having been given
  `/mesh/client`. Every member serving its user lets it in, so it's cut off only when all of
  them are unavailable.
- **Visitors.** A user can share a view of an anchor with a key from outside the mesh, the
  same way as with anyone else (`hk anchor share`). A key that the mesh's grants have never
  mentioned is a visitor, and holds `/anchor/read` and nothing more. Members serving the owner
  let a visitor in on the clients' port, as a thin client, and serve it only what the shared
  views reach.

### Block access tokens

Block access tokens (see [[Protected Meshes#Block access tokens]]) are computed and checked,
but nothing requests them yet.

## Machines, users and devices

Not yet implemented, beyond what's described above.

- **Separating devices from machines.** The owner would get their own device key, like any
  other account, and `node.key` would identify only the machine. This waits until machines
  are admitted by grants of their own. Until then, an invite certifies the joining machine as
  a device, and a single ID is all that's needed.

## Roles and grants

Grants on the mesh and on anchors, including `stands`, are implemented (see [[Grants]]).
Roles aren't implemented yet. The design is modelled on SQL's permissions, because a SQL
database server, like a member machine, is trusted to enforce them.

| SQL | Here |
|---|---|
| role | A user, or a named role that's granted to users and to other roles. |
| superuser, `CREATEROLE` | Mesh commands: `/mesh/machine`, `/mesh/user`, `/mesh/grant`. The **operator** holds `/mesh`. |
| database owner | The user whose first grant created the mesh: the first operator. |
| table owner | Each user, for their own view of every anchor, on which they hold `/anchor`. |
| `SELECT` | `/anchor/read`: see what an anchor's value reaches. |
| `INSERT`, `UPDATE` | `/anchor/write`: the holder's sets on an anchor count for its owner too. |
| `WITH GRANT OPTION` | `/anchor/grant`, `/mesh/grant`: pass on what one has. |
| `GRANT role TO user` | `/role/member` on the role. |
| row-level security | Grants on a path within an anchor, if ever needed. |

- **Users are keys.** A user is identified by its root key, as a `libp2p-key` CID, much like a
  `did:key` (a standard way of naming an identity by its key). Every key exists, in a sense,
  but a mesh **recognizes** a key as a user only once it's been given `/mesh/user`. An
  unrecognized key can't act in the mesh, just as a database account can't log in before it's
  been given a role. (Implemented.)
- **Roles are names** within the mesh, not keys. The machines enforce them, so no one needs to
  prove that they hold one. A role is identified by the raw identity CID of its name, like a
  tag (see [[Claims]]).
- **The roster consists of grants too.** Admitting a machine means giving it `/mesh/machine`,
  which only someone holding both that command and `/mesh/grant` can do. So if one user's
  device is stolen, it can't admit a machine that would then hold everyone's data.
  (Implemented. A mesh without grants still merges any member's roster into everyone else's.)
- **Writers share an anchor** the same way one user's devices do: each name is a multi-value
  register (it keeps all concurrently written values), and concurrent writes appear as
  conflicts (see [[Anchors and Names#Conflicts]]). (Implemented.)
- **Permissions apply to the owner's view.** A grant on an anchor isn't a permission on that
  anchor everywhere. It belongs to the owner, and means "I'll accept your sets on this as
  mine". So an anchor imported from another user, or one with a well-known nonce (the bytes
  inside an anchor), is still separately each user's own. (Implemented.)

### Commands

Privileges are called **commands**, named the way [UCAN](https://github.com/ucan-wg/spec) (a
specification for delegating permissions) names them: lower-case paths starting with `/`,
where a shorter path covers the longer ones under it. For example, `/anchor` covers
`/anchor/write`, but `/mesh` doesn't cover `/meshes`. `/` covers everything. A command
describes what its holder may do themselves: being a user means holding `/mesh/user`, and the
ability to recognize others means holding that and `/mesh/grant`. The mesh commands are
implemented, as described in [[Grants#Commands]]; the rest aren't yet.

| Command | On | Allows |
|---|---|---|
| `/mesh/machine` | the mesh | Being a machine of the mesh. |
| `/mesh/user` | the mesh | Being a user of the mesh. |
| `/mesh/grant` | the mesh | Giving and taking away mesh commands that one holds. |
| `/anchor/read` | a view of an anchor | Seeing what its value reaches. |
| `/anchor/write` | a view of an anchor | Making sets for the owner's view, which count there. |
| `/anchor/grant` | a view of an anchor | Granting commands that one holds on it. |
| `/role/member` | a role | Holding whatever the role holds. |

### The `grant` claim

This is implemented for the mesh, as described in
[[Grants#The grant claim]]; what follows is the whole design. A `grant` is a
[[Claims|claim]] type of its own, signed by a device of the user who makes it (the first one is
signed by the founder's root key).

| Key | Type | Meaning |
|---|---|---|
| `claim` | `"grant"` | |
| `target` | `[Link]` | Who the grant is for: users' root keys, machines' keys, or roles. It's a set, as every claim's targets are. |
| `on` | `Link` | The anchor or role the grant is about; omitted for the mesh. |
| `add` | `[string]` | Commands given, sorted and without duplicates; omitted when empty. |
| `del` | `[string]` | Commands taken away, sorted and without duplicates; omitted when empty. |
| `stands` | `[Link]` | Present only when `del` includes `/anchor/write` (or a command that covers it): the last of the targets' sets on `on` that still count. |
| `prev` | `[Link]` | The latest grants the signer had seen; empty for the first. |

```json
{"claim": "grant", "add": ["/anchor/write"], "on": {"/": "bafyqag…"}, "prev": [{"/": "bafyrei…"}], "target": [{"/": "bafzaa…"}]}
```

- **Grants have a history.** A mesh's grants form one history, linked through `prev`, just as
  an anchor's sets do. It's separate from the histories of the mesh's anchors.
- **The mesh is identified by its first grant**, which gives the founder `/`, making them its
  first operator.
- **Removal is also a grant**, never a [[Claims|tomb]] (retraction). A tomb has no position in
  a history, so it can't express what came before or after it.
- **A grant counts if its signer was able to make it** in the state named by its `prev`. So
  whether someone was an operator when they signed has a single answer, which every machine
  computes the same way from the same grants, whatever order they arrived in.
- **Removal undoes concurrent grants.** Suppose someone loses a command that one of their
  grants needed. That grant doesn't count unless the removal came after it, meaning the removal
  named it (or something after it) in its `prev`. This applies whether the command was taken
  from the person directly, or lapsed because whoever had given it to them was removed. So a
  stale or stolen device can't act in the window before it learns it has lost a command, nor
  can it act later by naming grants from before the removal. There's no cutoff based on time,
  since a grant that names an old `prev` is concurrent with the removal however late it's made.
  When two operators concurrently remove each other's permissions, the one who became an
  operator earlier in the history keeps them; the founder always does.
- **Writes after access is removed.** Sets on a shared anchor don't record which grants they
  saw. If they did, a writer whose access had been removed could forever claim to have seen
  only an older state. Instead, a grant removing `/anchor/write` names, in `stands`, the last of
  the grantee's sets that count, similar to revoking a device (see
  [[Keys and Users#Revocation]]). Any of their sets that doesn't come before one of those
  doesn't count, although it stays in the history.
- What someone gave lapses when they can no longer give it, however that happens (losing their
  `grant` command, the command they gave, or `/mesh/user`), unless someone else also gave it.
- A single grant may give and take away, but not overlapping things: nothing in its `add` may
  overlap anything in its `del`. So each grant has a single meaning.
- **Revoking a device** works for grants as it does for other claims (see
  [[Keys and Users#Revocation]]). Grants the device signed up to the trusted signature are
  signed again and still count. Later ones don't, whatever `prev` they name, because the
  boundary is the device's chain of signatures, not a time. The revocation and the re-signing
  travel with the grants to every machine.

Prior work: the Matrix messaging protocol authorizes each event against the state formed by the
events before it. Ink & Switch's Keyhive and `@localfirst/auth` keep signed histories of
membership, and `@localfirst/auth` undoes concurrent actions by a removed member, as above.

### Devices and certificates

A user's `device` certificate says that a key acts for the user. Whether the mesh must also
recognize that key depends on what the key can reach:

- **Devices that only sign** (clients, and accounts on someone else's machine): the
  certificate is enough. The machine the device acts through checks the certificate and that
  the user is recognized.
- **A machine hosting only its own user** receives only what counts for that user, so its
  certificate could be enough, if the mesh allows users to add such machines themselves (this
  would be a setting of the mesh).
- **A machine hosting other users** holds their unencrypted data, placing it inside the trust
  boundary, so it needs `/mesh/machine` from an operator. (Today this is required of every
  machine.)

### Meshes don't merge

The users of one mesh join another by being recognized there and importing an export of their
data (`hk dag export`). If they keep their own root keys, their certificates and signatures come
along, so what they said counts for them as before, with nothing needing to be signed again.
Under a new key it wouldn't count. Merging meshes without sending all the data again may be worth
investigating for efficiency.

## Across the boundary

Implemented: protected meshes; and visitors reading, writing and passing on what's shared with
them, through a member (see [[Mesh#Visitors]]). The rest isn't implemented yet.

- **Friends** hold encrypted data in a protected mesh, as they do now. A paid storage node works
  the same way: it's a member of its company's mesh, in which the customers are users, and it's a
  friend to each customer's mesh.
- **Capabilities** (designed in [[Capabilities]]). Sharing with someone outside the mesh means
  giving them keys rather than permissions. Each shared anchor is encrypted ("sealed")
  separately and is owned by a key of its own, which determines what counts in it without any
  mesh, with keys derived down its tree. So sharing a folder turns it into an anchor. A block
  access token only lets a holder that can't read a block decide whether to hand it over; read
  access itself means having the decryption key.
- Revoking someone's read capability means encrypting new content under a new key. This is one
  reason that grants, not capabilities, are used inside the boundary: there, trust makes the
  encryption unnecessary.
- **UCAN at the edge.** [UCAN](https://github.com/ucan-wg/spec) tokens are signed chains of
  delegation starting from a resource's owner. They suit a remote client or someone outside the
  mesh, with a member machine checking the chain when it's used. They don't fit inside the mesh:
  revocation becomes an ever-growing set of revoked tokens with no place in a history; tokens
  expire according to clocks; a required nonce (random value) means equal grants aren't equal
  blocks; and their verification assumes a single executor, whereas here every machine checks
  every claim.

## Phases

1. One daemon per machine serving every user of the mesh, with hosting, serving and placement
   done per user. **Done.**
2. The `grant` claim and its history: recognizing users, the operator, and a roster made of
   grants. **Done**, except for separating devices from machines, and named roles.
3. Grants on anchors, `/anchor/read` and `/anchor/write`, and removing them. **Done**, both
   between accounts sharing a repo (3a) and across machines, for guests (3b).
4. Remote clients. **Done**: clients that keep their own repo as a cache, and thin clients that
   keep none.
5. Capabilities for sharing outside the mesh. **Begun**: visitors (keys outside the mesh that
   users share views with, to read, write and pass on, through a member that enforces this using
   native grants, with the visitors' sets and grants signed by their own keys), and grants that
   give access for a limited time, judged by each machine's clock. **To come**: capabilities that
   no member needs to enforce, on sealed anchors judged by their own keys.

## Open questions

- Whether restoring write access should exclude the sets made while it was removed. That would
  require sets to record which grants they had seen.
- Whether to make every user's root anchor one well-known anchor, with each user's root being
  their view of it, so that applications could refer to "the root" without knowing whose it is
  (see `IDEAS.md`).
- The format of the mesh setting about machines that users add themselves.
- How a machine joining late fetches and checks grants: the whole history, as now, or a snapshot of
  the current state with its latest grants, once there are too many to send each time or to process
  at quadratic cost.

Source: `src/account.rs`, `src/grants.rs`, `src/keys.rs`, `src/net/clients.rs`, `src/net/daemon.rs`, `src/net/grants.rs`, `src/net/hosts.rs`, `src/net/mesh.rs`, `src/net/node.rs`, `src/vault.rs`.
