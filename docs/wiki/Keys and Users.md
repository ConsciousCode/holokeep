Holokeep identifies machines and people by cryptographic keys. This page
describes those keys, how claims are signed, how a lost device is revoked,
and how several users can share one repo.

## Keys

All keys are **ed25519** (a public-key signature scheme). A key is named by
a CID (content identifier): the identity multihash of its public key in
protobuf encoding (`08 01 12 20`, then 32 bytes), with the `libp2p-key`
codec (`0x72`). An identity multihash contains the data itself instead of a
hash of it. As a result, a node's key *is* its peer ID in libp2p (the
networking library). A node's secret key is stored the way libp2p stores it,
as a protobuf keypair, in the file `node.key` in the repo, with permissions
mode 0600 (readable only by its owner).

## Devices and users

- A **device** is a key that acts for a user: on a machine, an account's key
  (see [[#Accounts]]), which for the repo's owner is the machine's own key
  until it's split from it (see [[#Devices apart from machines]]).
- A **user** speaks through a *root key*, and is named by their **first
  event**: a `user` [[Claims|claim]] the root key signs, naming the root and
  committing it to the key to succeed it (see [[#Root key rotation]]). The
  user's name is the sha2-256 of that claim, under the `libp2p-key` codec, so
  it reads like an RSA peer ID (`Qm…`). Users made before 0.5.0 were named by
  the root key itself, until they're named by a first event once (see [[#A
  user named by their first event]]).
- The root key signs only certificates, and the user's root events: their
  first, and each rotation (see [[#Rotating]]). A
  certificate is a `device` claim that names device keys: signed by the root
  key, it says those devices act for the user. To revoke a device, the root
  key signs a `tomb` (retraction) of that claim.
- Devices sign everything else.

Wherever it's judged who signed or what was granted, a root key stands for the
user whose first event it signed, or who rotated to it: a grant naming the
root key, or signed by it, is the user's. Every root a user has had names
them so; only the latest signs for them.

A repo has no user until it creates a mesh (a group of machines that share
data). The first `hk node invite` generates the root key, signs the user's
first event with it, prints the recovery code once (on stderr, as the ticket
is stdout), and certifies both this device and the one joining, then splits this
machine's device from its key (see [[#Devices apart from machines]]). Before that point, claims
are accepted on trust. The node signs them anyway, so that they count (take
effect) once the user certifies the device. Joining meshes or merging them
consists of certifying devices; nothing has to be signed again.

## Signatures

A signature is itself a claim, whose targets are the claims it signs:

```
{"claim": "sign", "target": [claims…], "by": <key>, "at": <secs>, "prev": <previous sign>, "sig": <64 bytes>}
```

- `sig` is the ed25519 signature over the canonical dag-cbor encoding of the
  same map **without** the `sig` field.
- Signatures are kept outside the claims they sign. This way, equal claims
  are still identical blocks no matter who makes them (a keep made on two
  devices is one keep with two signatures), and small claims can still
  dissolve (be stored entirely within their own CIDs).
- When a batch of claims is committed, one signature covers everything in the
  batch.
- **Chains.** Each signature names the same device's previous signature in
  `prev` (omitted on the first). The previous signature is read while holding
  the database's write lock, so an honest key has exactly one chain. If the
  chain forks (two signatures with the same `prev`), a copy of the key is in
  use somewhere, and `hk device list` reports `forked`.
- **Gaps.** A node is sent only the signatures of what it holds, so its copy of
  another device's chain can have some missing. `hk device log` lists them as
  `not here`. Collected signatures leave no gap: their place in the chain is
  kept (see [[Replication and Retention#Collecting claims]]).

## Revocation

Revoking a device does two things:

1. Everything the device signed stops counting.
2. The node doing the revoking then uses its own key to re-sign whatever only
   the revoked device had signed, up to a signature that the user names.
   (`hk device log` lists the signatures.)

Because signatures form a chain, nothing made later can appear among the
earlier ones, so a thief can't backdate anything. What the device said
before it was lost still stands, and nothing it said afterwards does.

- `hk device log <peer> --claims` lists what each signature covers, and
  whether this device's signature is the only thing that makes each claim
  count.
- `hk device revoke` lists what would stop counting, trusting what it's told,
  and asks for confirmation before going ahead. Pass `--yes` when there's no
  terminal to ask on, or `--dry-run` to only look.
- `--until` names the last signature to accept. If the key's chain has
  forked, it takes a signature for each chain, because a time wouldn't say
  which chain you mean.
- What's trusted is found by following the chain back from the last signature
  accepted, which ends at a gap. So `hk device revoke`, `hk device split` and
  `hk device rotate` first have the running node fetch the missing signatures
  from members, and warn if any can't be had: then what was signed before the
  gap isn't trusted.
- The claims that keep the user's sealed root and root anchor (the user's
  top-level directory) are re-signed in any case, since losing either would
  be harmful.
- In each mesh of the account's with grants, the revoked device's
  `/mesh/machine` and `/mesh/client`, if it holds them, are taken away by a
  new grant, since the grant that gave them still counts whoever signed it.
  So no mesh lets it in any more (see [[Grants]]). A mesh with no grants lets
  in its roster, which revoking can't change, so `hk device revoke` says to
  `hk node forget` it there.
- Anchors the device served are no longer served by anyone. Each serve claim
  routing one to it is retracted, whoever made it, and those it made itself
  aren't signed again, whatever's trusted. A revoked device isn't listed in
  the mount's `machines/` (see [[Servers]]).
- Every member checks what the others say they host every 10 seconds, as it
  does its clients. A device revoked while it stays connected (still a
  machine for another user, say) hosts its user no more, and each session it
  has open of a served anchor, a shell or a tunnel is ended, not just refused
  its next message.

What revoking can't take back is what the device already knows. It held the
mesh's plaintext and its swarm key, and the read keys of whatever sealed
anchors it could read (`hk cap rekey` changes one's read key). And since the
sealed root is kept in the mesh, it has a copy of that, which only the
passphrase guards. Changing the passphrase seals the root again, but doesn't
change copies already taken.

## Devices apart from machines

A machine's `node.key` names it in the mesh: it's the machine's peer ID, what
`/mesh/machine` is given to, what anchors are served by and what its name is
given to. On a machine that hasn't been split, the same key is also its
owner's device, certified by the root, so the machine signs for the user, and
revoking the device takes the machine out of the mesh as well.

`hk device split` gives the repo owner's account a device key of its own,
apart from the machine's, as every other account has (see [[#Accounts]]). It
asks for the passphrase (or takes `HK_PASSPHRASE`), then, in one batch:

1. It makes a key, which the root certifies.
2. The root retracts the machine key's certificate with a `tomb`, as revoking
   does.
3. The new key signs again everything the machine key alone signed, up to its
   last signature here, so it all still counts. Unlike revoking, this includes
   the serve claims routing anchors to the machine, which still serves them.
   `--until` names the signatures to trust instead, one for each fork, and is
   needed if the machine key's chain has forked.

The key is kept in `accounts/<uid>.key` once the batch is in, and the account
signs with it from then on. The machine is still the mesh's, by its
`/mesh/machine` grant, which the split requires, and still hosts the user,
saying so with the new key's signature over its peer ID (see
[[Mesh#Hosting]]). It keeps its name, its shell and whatever it served.
`hk device list` shows its key as `machine`.

- Revoking the device key afterwards leaves the machine in the mesh, for any
  other user it hosts, but it no longer hosts this user. Revoking the machine
  key, from another machine, takes away its `/mesh/machine` and the anchors it
  served, as before.
- The machine that makes a mesh is split from the start: the first
  `hk node invite` splits it once it has made the user. A machine that joins
  is its user's device by its machine key until `hk device split` is run on
  it. (`hk node invite --device` certifies a key other than the joiner's
  machine key, as for an account on a shared host.)
- A running node takes the new key up when it's told to reload, which
  `hk device split` does. A process that opened the repo before the split,
  such as the mount, is refused the next time it signs, since what the machine
  key signs no longer counts for anyone: restart it.
- Older builds follow the claims, but take a split machine for a revoked
  device, so they don't list it in the mount's `machines/`.
- A volume's superblock seals the machine key, not the device key, so
  `hk volume restore --same-node` brings back a machine that isn't split.
  Split it again.

## The sealed root

No machine stores the root key in the clear. Instead it's **sealed**
(encrypted) with the user's passphrase into a dag-cbor block, which the mesh
keeps like any other block. It's opened only on a node that's inviting or
revoking a device, and then forgotten. The block has this form:

```
{
  "cipher": "xchacha20poly1305",
  "kdf": "argon2id",
  "key": <key CID>,
  "memory": <KiB>, "passes": <n>, "lanes": <n>,
  "salt": <16 bytes>,
  "nonce": <24 bytes>,
  "sealed": <ciphertext>,
  "what": "vault"            (only when more than a key is sealed)
}
```

- The passphrase is turned into a 32-byte key by argon2id version 0x13 (a
  deliberately slow key derivation function), using the cost settings and
  salt recorded in the block. The default cost is the second recommendation
  in RFC 9106: 64 MiB of memory, 3 passes and 4 lanes.
- The plaintext is the protobuf keypair, followed by anything else sealed
  along with it (such as a vault's secret; see [[Protected Meshes]]).
- The associated data (authenticated along with the ciphertext, but not
  encrypted) is the bytes of the key's CID, followed by `0x00` and `what` if
  `what` is present. So a sealed block can only be opened as the key it
  claims to be.

Whoever holds the passphrase is the user. A stolen device gives its thief no
more access to the root key than anyone else has.

### Changing the passphrase

`hk device passphrase` asks for the old passphrase, then the new one twice (or
takes them from `HK_PASSPHRASE` and `HK_NEW_PASSPHRASE`). It then:

1. Seals the root key again with the new passphrase, and keeps the new block.
2. Retires every seal from before. It retracts each keep of each old seal,
   including keeps by devices revoked since, which no longer count but are
   still keeps. A seal is **retired** once every keep of it has been retracted
   by a tomb that counts. Retired seals are passed over everywhere: the old
   passphrase opens nothing, tickets and `hk dag export --sealed-root` carry
   only the new seal, and revoking a device, which keeps any seal that only the
   revoked device kept, doesn't bring an old one back. The user's other
   machines do the same once the retraction reaches them.
3. Seals the vault again for friends holding it, if it was sealed (see
   [[Protected Meshes]]), and writes this machine's volume superblocks again.

Copies of an old seal taken already still open with the old passphrase: a lost
device's, a backup CAR's, or another machine's volume superblocks, which only
`hk volume seal` on that machine writes again. So a new passphrase guards
against the old one leaking from now on, not against a copy someone already
has. That needs a new root key (see [[#Root key rotation]]).

## Root key rotation

### The next key

When a user is made, or named by their first event (below):

1. A new key is made, the one to succeed the root.
2. It's sealed under a new **recovery code**, not the passphrase, so knowing
   the passphrase isn't enough to rotate. The code is 160 random bits, written
   as 32 letters and digits in eight groups of four (case, spaces and dashes
   don't matter when it's typed back). The sealed block says `what: "next"`,
   and is kept as the sealed root is: revoking a device keeps it if only that
   device did.
3. The root is committed to the new key: the user's first event, a `user`
   claim, names it by its **hidden name** (see [[Claims]]). The claim targets
   the root key, which every member can link to, so it reaches every member,
   and tickets and `hk dag export --sealed-root` bring it and the sealed key
   along.
4. The code is printed once. It's to be written down and kept off the user's
   machines.

A key's hidden name is the sha2-256 of its public key, protobuf-encoded as
libp2p encodes it, under the `libp2p-key` codec: the form libp2p gives RSA
peer IDs. The encoding says what kind of key it is, so the commitment fixes
the kind too. The sealed block is bound to the hidden name and holds the key
only inside its ciphertext. So the next key is seen by no one until it's
used: should a kind of key ever be broken so that its secret can be worked out
from its public key, a key no one has seen can't be, and a rotation can move
to another kind (KERI commits to a digest for the same reason).

It's done once. A lost code can't be replaced short of rotating, which needs
it. `hk device recovery --check` asks for the code (or takes
`HK_RECOVERY_CODE`) and says whether it opens the key committed to, without
saying which key, changing nothing. `hk device list` shows, on the user's
line, the root key and the next key's hidden name.

### A user named by their first event

Naming a user by their root key left a gap: someone with a copy of the root
could fork the chain of signs from before a commitment and commit to a key of
their own, under the same name. KERI closes it by naming an identity by the
hash of its first event, the *inception*, which holds the first key and the
commitment to the next. A rival first event hashes to another name, so it's
another user, not a rival for this one. Then only the key committed to can
rotate, and no witnesses are needed. Witnesses were weighed and set aside:
with two or three machines, a stolen one is a third of them, and counting
machines invites making more.

`hk device recovery`, for a user named by their root key, asks for the
passphrase and names them by a first event, once: it makes the next key and
the code as above, signs the first event with the root, and renames each
account here of that user. Nothing is signed again, and nothing moves:

- The root key speaks for the user as before, so device certificates, and
  everything devices signed, keep counting.
- Grants naming the root key, the mesh's first grant among them, are judged
  as naming the user, and those it signed as signed by the user.
- The root anchor comes from the user's first root key, not their name, so
  it's the same anchor, with what it had.
- A `[[user]]` entry in `config.toml` naming the root key names the user.
- Each machine of the mesh takes the name up for its own accounts of the user
  once the first event reaches it, at its next announce. Till then, a machine
  of a named user tells members it hosts them by their root key too, so those
  yet to hear can place it.

If a root key has signed two first events, a copy of it is at work: neither
is taken up, and the key stands for no user's name.

Views of anchors are named by their owner, so a view another user was given
under the root key's name isn't carried over to the new one; holokeep had
one user when this was made, with none.

### Rotating

`hk device rotate` asks for the passphrase and the recovery code (or takes
`HK_PASSPHRASE` and `HK_RECOVERY_CODE`), opens the key committed to, and makes
it the root. In one signature by the new root, it says:

```
{"claim": "rotate", "target": [<the event it follows>], "key": <new root>, "next": <hidden name>}
```

- **The event it follows** is the user's latest root event: their first, or
  the last rotation. `key` is the key that event committed to, and `next`
  commits the new root in turn to a new key, made and sealed under a new
  recovery code as above, printed once. The old code opens nothing after.
- **What still counts.** The same signature signs again every claim the old
  root signed, but signatures, up to its last signature here, so the device
  certificates and grants it signed count still. The old root then signs
  nothing that counts. `--until` names the last signature to trust instead,
  one for each fork, and is needed if the old root's chain has forked: a copy
  of it has signed, and which fork to trust is the user's to say.
- **What doesn't change.** The user's name, their root anchor, their
  accounts, and every root they've had naming them. Grants and views naming
  an old root are the user's still.
- The new root is sealed with the passphrase, or a new one with
  `--new-passphrase` (asked for, or from `HK_NEW_PASSPHRASE`). The old root's
  seals, and the spent next key's, are retired, as a change of passphrase
  retires its old seal, and the vault and this machine's superblocks are
  sealed again.

A rotation counts only if the key its event committed to signs it. Each
machine works out the chain of root events from the first, so a rotation
signed by any other key is nothing, whatever order claims arrive in.

Two rotations from the same event, both signed by the key committed to, mean
that key has been copied, or the user rotated twice at once: **neither
counts**, and the root stays as it was before them. First seen would let
machines disagree, and the smallest CID winning would let whoever holds a
copy of the key grind for a smaller one. It takes a purposeful mistake, so there's
no remedy yet short of a purge, which holokeep lacks.

## Accounts

One [[Storage|repo]] can serve several users. Each is an **account**,
identified by a numeric user ID (uid). An account has a device key stored in
`accounts/` (the repo owner's is `node.key` until it's split from the machine;
see [[#Devices apart from machines]]) and, once it's in a mesh, a
user. An account belongs either to a user of the host machine, or to an
otherwise unused uid for a user that the machine hosts but who has no login
there.

A catalog (the node's index) acts for one account at a time. What it says is
signed with that account's key, and what it sees (tags, keeps, anchors and
devices) is what counts for that account's user. A daemon (the background
node process) serving several accounts views the data as each of them in turn
(see [[Mesh#Users sharing a mesh]]).

A block isn't owned by a single account; several can have it. What each
account can see is:

- the blocks it stored here within the last grace period (the time before
  unkept data may be collected); and
- whatever a keep or anchor counting for its user holds (see
  [[Replication and Retention#What each holder holds]]).

Anything else is as good as nonexistent to the account: it can't read it, its
mesh can't fetch it, and members who ask hear nothing about it. Knowing a
block's CID doesn't give permission to read it. Each block's bytes are stored
only once, and are retained as long as any account has them.

`hk node run --shared` lets other users of the host machine use the daemon's
socket. The daemon identifies them with `SO_PEERCRED` (the operating
system's report of who is connected). The repo owner and root (the system
administrator) may ask for anything. Others may fetch, keep and tag as their
own accounts, and add and read: `hk add`, `cat`, `get` and `block get`, run
against a repo another user owns, go through its daemon. What a host user
fetches is fetched for that user's account, if the mesh serves it.

Adding and reading work as a thin client's do through its member (see
[[Mesh#Thin clients]]): the host user's own `hk` reads and imports their files,
as them, and passes the daemon the blocks (`put`), which keeps each that
matches its CID for their account, if there's room and it's within the
account's quota; to read, it gets the blocks their account may see (`get`)
and writes the files itself. So the daemon, running as the repo's owner,
opens nothing of theirs, and they can add only what they can read. Blocks
travel on the socket in base64. `--nocopy` is refused, since the daemon
would read the files later, as its owner, and so is `--copies`, which is the
owner's to say. The repo's directory, and those above it, must let the host
user through (mode 711) to reach the socket.

Besides the host's users, a repo has internal accounts:

- **A vault** for each host user (see [[Protected Meshes]]). It's made the
  first time it's needed. A running node needs it straight away, to keep
  published capabilities current, so any account whose node has run has one,
  even if it has protected nothing. Its uid is the user's uid with the
  top bit set (`0x8000_0000 | uid`), so uid 1000's vault is 2147484648. It
  has a key and a secret in `accounts/`; the secret is also what
  [[Capabilities]] are derived from.
- **A friend's vault**, held here in a protected mesh, from 3221225472
  (`0xC000_0000`) up. It's recognised by its mesh being protected, not by its
  uid, because `hk node invite --account` may give any uid to an account
  served for someone who isn't a user of the host.

### Who a user is on each machine

A mesh user, identified by their name (or by their device key before they're in a mesh),
acts on each machine as one of that machine's users. Each machine decides this for
itself, so the same person can be `alice` on one machine and `al` on another:

1. A `[[user]]` entry in the repo's `config.toml` (see
   [[Configuration#Users]]) says which of the host's users it is.
2. Otherwise, its account here, if it has exactly one whose uid is a user of the host
   (listed in `/etc/passwd`). This is how the repo's owner is themselves on their own
   machines, and how a host user who joined through `--shared` is themselves.
3. Otherwise, it's **nobody** (passwd's `nobody`, or uid 65534 if there isn't one).
   Nobody is also the result when:
   - it has accounts under several of the host's users and no entry picks one, so an
     ambiguity gives no access rather than a guess;
   - it would be root, but no `[[user]]` entry in a repo root owns says so (root is
     never had from an account);
   - its only accounts are internal ones (vaults, friends' vaults, and accounts served
     with made-up uids such as `--account 4000000001`). These have holokeep accounts for
     their data, but they aren't users of the host.

`hk account as <user>` says who a user acts as here and why. With no user, it lists
every user the machine knows of from its accounts and its config. A served anchor's
service is told this uid in each attach (see [[Servers#Who is allowed]]), and the
machine's shell runs as it (see [[Servers#The shell]]). Nobody gets no shell, because
nobody is shared by every unmapped user and by system services, which could then reach
each other's processes.

`hk account ls` lists every account, with:

- its uid;
- what it is;
- the key the repo signs with for it;
- its user;
- the meshes it's in;
- how many keeps count for it;
- how much space what it holds takes here.

## Restoring a user

`hk device restore` makes a repo a device of a user when there's no other
device to invite it. It needs the user's sealed root key to be in the repo,
for example brought in by `hk dag export --sealed-root`. The command tries
the passphrase on each user's sealed root found in the repo, signs a
certificate for this device, and joins the user the root speaks for. It refuses if the repo
already has a different user. The user's other devices remain certified,
because a lost device can't report itself lost: revoke those yourself with
`hk device revoke`.

### From a volume's superblock

Each volume of a node can carry a **superblock**: what it takes to bring the
node back from that volume alone, should every other disk of it be lost. It's
a small dag-cbor file per node writing to the volume, named by the node's peer
ID, in `.superblocks` in a flatfs directory or `<file>.superblocks` beside a
database volume. It holds:

- the node's key, sealed with the user's passphrase, with the mesh's swarm key
  sealed after it;
- the user's root key, as it's sealed in the repo;
- the repo's config, and the node's volumes by name and label;
- the main mesh's members and where they listened.

Sealing takes the passphrase, which the daemon never has, so superblocks are
written by commands that ask for it. `hk volume add` writes the new volume's
when the passphrase is at hand (`HK_PASSPHRASE`, or a terminal to ask at), and
`hk volume seal [name...]` writes them for volumes already attached. A repo
with no user yet writes none, since there's nothing to restore as.

`hk volume restore <path>` makes a repo from one. It writes the config,
attaches the volume and catches up with it, then restores the user from the
sealed root, as `hk device restore` does. The claims about what's on the
volume went there with it (see [[Replication as a Balance#Choosing a volume]]),
so what was kept there is kept again. The node gets a fresh key, certified by
the root, so two machines restored from copies of one volume can't both be one
node; a member then invites it to the mesh. `--same-node` brings back the old
key instead, with the swarm key and the members, so the node is in the mesh
again as it was: that's for a machine that's gone for good. Where several nodes
write to the volume, `--node <peer ID>` says whose superblock to use. The other
volumes the node had are named, to add where they're found.

## Recomputing what's authorized

The `authorized` table holds the conclusions drawn from certificates and
their tombs. It's computed again whenever a claim that might change it
arrives: a certificate, a tomb of a certificate, or a signature by a user's
root key. A signature by a device can't change the table, so it doesn't cause
any recomputation.

The table covers the users who have an account here, and also the users of the
main mesh as its [[Grants|grants]] list them (`mesh_users`). The
certificates of those mesh users travel with the grants. This lets a machine
identify a user's devices whether or not it hosts that user, so it knows who
signed data that's shared (see [[Mesh#Users sharing a mesh]]). Which keys a
claim counts under is still determined only by the users of the local
accounts.

Source: `src/keys.rs`, `src/claim.rs` (`Sign`, `User`), `src/account.rs`, `src/store/claims.rs`, `src/vault.rs` (`vault_of`, `FRIENDS`), `src/runas.rs`, `src/main.rs` (`accounts`, `runs_as`).
