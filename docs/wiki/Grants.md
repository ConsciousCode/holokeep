**Grants** say what users and machines may do in a [[Mesh|mesh]]. A grant is a
[[Claims|claim]] that gives or takes away *commands* (permissions), and a mesh's
grants form a history. Once a mesh has grants:

- its machines are those given the command `/mesh/machine`;
- its users are those given `/mesh/user`; and
- a user may let others read or write the user's view of an anchor (see
  [[#Grants on anchors]]). An *anchor* is a name whose value changes, and a
  *view* is one user's version of it.

The reasons for this design, and what's planned beyond it, are on [[Sharing]].

## Commands

A command is a path in lower case, starting at `/`. It consists of names made of
letters, digits and `-`, each following a `/`. This is how
[UCAN](https://github.com/ucan-wg/spec), a specification for delegating
permissions, names commands. A command **covers** itself and every longer command
under it: `/mesh` covers `/mesh/user` but not `/meshes`, and `/` covers
everything.

| Command | Allows its holder |
|---|---|
| `/mesh/user` | To be a user of the mesh: the user's accounts are served, and using grants requires it. |
| `/mesh/machine` | To be a machine of the mesh: it's let in, listed, and given unencrypted data. |
| `/mesh/client` | To be a [[Mesh#Clients\|client]] of the mesh: a user's device that isn't a machine. Every member serving its user lets it in on the port where that member listens for clients, and the mesh relies on it for nothing. `hk node invite --client` gives this command. |
| `/mesh/grant` | To give and take away those mesh commands that the holder holds. |
| `/mesh` | All of the above. A holder is called an **operator**. |
| `/` | Everything. This is held by the founder. |
| `/anchor/read` | On a user's view of an anchor: to see the view, and what it reaches. |
| `/anchor/write` | On a user's view of an anchor: to have one's `set` claims on the anchor count there, on the user's behalf. |
| `/anchor/grant` | On a user's view of an anchor: to give and take away those commands on the view that the holder holds. |
| `/anchor` | All three of these. Each user holds it on their own view of every anchor. |
| `/serve/shell` | On a user's own key: for a device of theirs, to be let in to the shell of a machine (see [[Servers#The shell]]), in the user's name. Only the user's root key gives it; see [[#What devices may do in a user's name]]. |
| `/serve/tunnel` | On a user's own key: for a device of theirs, to reach a machine's own ports through its tunnels (see [[Servers#Tunnels]]), in the user's name. Only the user's root key gives it. |
| `/serve` | Every such service: the shell and tunnels, and any to come. |

A key counts as a machine only if it was given `/mesh/machine` itself, and as a
client only if it was given `/mesh/client` itself. An operator, who holds both
through `/mesh`, isn't thereby treated as a machine or a client.

## The `grant` claim

A grant is a claim of type `grant`. It's never dissolved (stored inside its own
CID). It's signed by a key of the user who makes it: either the user's root key or
a device key that the root key certified (see [[Keys and Users]]).

| Key | Type | Meaning |
|---|---|---|
| `claim` | `"grant"` | |
| `target` | `[Link]` | Who the grant is for: users' root keys, or machines' keys. |
| `on` | `Link` | The anchor the grant is about (see [[#Grants on anchors]]), or a role (planned: stored, but not evaluated). Omitted for a grant about the mesh. |
| `add` | `[string]` | The commands given, sorted and without duplicates; omitted when empty. |
| `del` | `[string]` | The commands taken away, sorted and without duplicates; omitted when empty. |
| `stands` | `[Link]` | Present only with a `del` that covers `/anchor/write`: the targets' latest sets on `on` that still count (see [[#Taking write away]]). |
| `prev` | `[Link]` | The most recent grants that the signer had seen, sorted by CID bytes; empty for the first grant. |
| `until` | integer | Allowed only without a `del`: the time at which what this grant gives ends, in seconds since the epoch (see [[#Expiry]]). Omitted for a permanent grant. |

A grant must have at least one of `add` and `del`. Nothing in one may overlap
anything in the other, where two commands overlap if one covers the other. For
example, `add: ["/mesh"], del: ["/mesh/machine"]` isn't a valid grant. This way
each grant has a single meaning.

Examples:

```json
{"add": ["/"], "claim": "grant", "prev": [], "target": [{"/": "bafzaa…"}]}
{"add": ["/mesh/machine"], "claim": "grant", "prev": [{"/": "bafyrei…"}], "target": [{"/": "bafzaa…"}, {"/": "bafzaa…"}]}
```

A mesh's grants form one history, connected through `prev`. The mesh is identified
by its **first grant**, which has a single target, the **founder**, gives the
founder `/`, and is signed by the founder. A grant that doesn't lead back to this
first grant through `prev` doesn't belong to the mesh. A grant that names another
grant that isn't here yet waits for it.

### Expiry

A grant that gives commands, and takes none away, may include `until`. What it
gives is then held only before that time, according to the clock of the machine
doing the evaluation.

- The expired grant stays in the history and still counts, so whatever was made
  after it stands as before.
- From the expiry time on, it gives nothing. So whatever its targets passed on from
  it goes too, just as when a giver loses their power, unless someone else also
  gave it.
- Whatever the targets set before then still counts.

A grant that takes commands away can't have an `until`. It lasts, because ending it
would give back what it took, and giving is what another grant is for.

Every machine evaluates grants as of the current time. So machines whose clocks
differ will disagree, for as long as their clocks differ, about grants that expire
in the gap between them. Members measure how far apart their clocks are, and a
daemon (the background node process) reports when its clock is more than 2 s from
the mesh's, but it still judges by its own clock (see [[Mesh#Clocks]]).

A daemon re-evaluates the grants within 10 s of a grant's expiry time passing,
along with who may read and write each view and who is let in. So a visitor whose
share has ended is shut out. A repo with no daemon running re-evaluates as of the
next time a grant is made there.

## Working out who holds what

Every machine reaches the same conclusions from the same set of grants, whatever
order they arrived in. A grant's **signers** are the users whose root key signed
it, or who certified a key that signed it and haven't revoked that key.

Some terms: a grant's **ancestors** are the grants it leads back to through
`prev`. The **state** at a grant's `prev` is the result of evaluating just those
ancestors.

1. **Validity.** A grant is *valid* for each of its signers who, in the state at
   its `prev`, held `/mesh/user`, `/mesh/grant`, and every command in the grant's
   `add` and `del`. The founder needs nothing.
2. **Concurrency.** Two grants are *concurrent* if neither is among the other's
   ancestors.
3. **Taking away undoes concurrent grants.** Take a valid grant and one of its
   signers. Evaluate the state at the grant's `prev` again, this time also applying
   those removal grants (grants with a `del`) that count and are concurrent with
   this grant. If the signer no longer holds what the grant needed, the grant
   doesn't count for that signer. This applies whether a command was taken from the
   signer directly, or disappeared along with what they'd been given by someone who
   was removed (rule 5). In this check, only what the grant's ancestors gave is
   held; nothing given concurrently can make a grant valid. So naming an old `prev`
   gains nothing, however late a grant is made.

   **The order of removals.** Grants with a `del` are decided first, in order of
   their most senior signer. The founder is most senior, followed by whoever was
   given a command covering `/mesh/grant` earliest, according to the ordering of
   grants described below. So if two operators concurrently take away each other's
   commands, the more senior one keeps theirs. The remaining grants are then
   decided against the removals that count.
4. **Removal wins.** Someone holds a command if a counting grant gives it to them
   (with an `add` that covers it), and no counting grant that is after it or
   concurrent with it takes it away (with a `del` that overlaps it).
5. **A gift depends on the power to give it.** A grant's `add` is effective only
   while one of its signers holds `/mesh/user`, `/mesh/grant` and each command it
   gives. This is computed starting from the founder and working outwards, so a
   chain of gifts that doesn't start at the founder gives nothing.
6. The founder always holds everything.

Grants are **ordered** by depth (the length of the longest `prev` path back to the
first grant), and then by CID bytes.

The implementation evaluates the state at each grant's `prev` from scratch, and
evaluates it a second time with concurrent removals applied, if there are any. The
cost is a low-degree polynomial in the number of grants, which is fine for the few
dozen grants a mesh has.

When a device is revoked, the boundary for what it signed is a signature, not a
time: grants it signed up to the trusted signature are signed again and count, and
later ones don't (see [[Keys and Users#Revocation]]).

## Grants on anchors

Every user holds `/anchor` on **their own view** of every anchor. A view is what
the sets that count for that user say the anchor is.

A grant `on` an anchor concerns the view of whichever user it's being judged from.
It says nothing about the anchor everywhere. Its meaning is: "I'll accept your
sets on this anchor as mine." So grants on anchors are evaluated separately for
each user who has signed such a grant on that anchor, treating that user as the
**owner** of a view. The rules above apply, with these substitutions:

- the owner takes the founder's place;
- `/anchor/grant` takes the place of `/mesh/grant`; and
- being a user is still decided by the mesh: the signer must hold `/mesh/user` in
  the mesh's state at the grant's `prev` (with concurrent removals applied), and a
  giver must still hold it for what they gave to be effective.

A mesh's operators and founder have no commands on a user's view merely by being
operators or founder. And once the owner is no longer a user of the mesh, no one
holds anything on their view.

### Visitors

A **visitor** is a key that isn't a user of the mesh, and that the mesh's own
grants have never mentioned (as founder, user, machine or client, whether given or
taken anything). A visitor may still be given commands on a user's view, and then
holds there what the grants say, as a user would.

- Not being a user, a visitor has no devices. It signs with its own key, which is
  the visitor.
- Its sets count where it may write. When its write access is taken away, the grant
  names which of its sets still stand, as for a user.
- Its grants on a view are judged like a user's, where it signs as itself. So it
  can pass on what it's allowed to give, to users or to other visitors, and what it
  gave lapses if it loses the power to give it.
- It has no views of its own, since it isn't a user.
- A user who has been removed from the mesh was mentioned by its grants, so can't
  be a visitor, and can't sign anything on a view.

See [[Mesh#Visitors]] for how a visitor reads, writes and passes access on.

### Where a grant is judged

Suppose B holds `/anchor/grant` on U's view of anchor A, and passes `/anchor/read`
on to C. B's grant is judged in U's view (where B is allowed to give this), and
also in B's own view (where B holds everything). If B's `/anchor/grant` is then
taken away in U's view, C also loses read access in U's view, but not in B's.

### Views

A user's view of an anchor has its own CID, which is also an anchor CID (see
[[Anchors and Names#Views]]): the identity CID of
`{"anchor": <its nonce>, "of": <user>}`. What a catalog (the node's index) shows
for a view is whatever counts in that user's view of the anchor, provided the
acting user is allowed to read it (because it's their own, or they hold
`/anchor/read`). Otherwise it shows nothing.

A set counts in owner O's view of anchor A if one of the first two conditions
holds, and the third also holds:

- it's for its signer's own view (it has no `for`), and O signed it; or
- it's for O's view (`for: O`; see [[Claims]]), and it's signed by O, by a user to
  whom O has given `/anchor/write` on A, or by someone whose set *stands* (see
  below);
- and no tomb (retraction) signed by O retracts it.

As a result, the owner and every writer who may read see the same history, and
concurrent writes merge and conflict just like writes from one user's several
devices (see [[Anchors and Names#Forks and merges]]). A writer's own view of the
anchor is separate: a set made for O's view doesn't count in the writer's view.

A reader sees the blocks that the view reaches, in its current and earlier values,
and what it mounts, as if they were the reader's own (see
[[Keys and Users#Accounts]]), without needing a keep of their own.

### Taking write away

Sets don't record which grants their signer had seen. If they did, a writer whose
access had been removed could keep claiming to have seen only an older state, and
carry on writing. Instead, a grant that takes `/anchor/write` away lists, in
`stands`, the writer's latest sets in the view that still count.
`hk anchor unshare` lists those of the writer's sets that none of their other sets
came after, one for each branch they wrote on.

- A set by that writer still counts if it's one of those listed, or comes before
  one of them through `prev`.
- Any other set by them doesn't count, although it remains in the history.

Giving write access back makes all of the writer's sets count again, including
those made in between, because sets don't record when they were made.

## What devices may do in a user's name

Some things a device does in its user's name go beyond what writing an anchor
does: a shell acts as the user's account on a machine. A device gets these only if
the user's **root key** says so. A device signs everything else as the user, so a
grant it signed would let a stolen device give itself a shell before anyone notices
it's gone.

- These grants are `on` the user's own root key, and their targets are device keys.
  Only grants that the root key itself signed count there; one signed by a device,
  even the user's own, gives and takes away nothing, and so does anyone else's.
- The commands are under `/serve`: `/serve/shell`, `/serve/tunnel`, and `/serve` for
  every one.
- There's no passing on, so there's no `/serve/grant`. What a grant gives is held
  unless a later or concurrent grant of the user's takes it away (rule 4 above), and
  only while the user holds `/mesh/user`. Expiry works as for any grant.
- Revoking a device ends what it was given, since it's no longer the user's device.
- A device holds none of them until it's given them. A mesh without grants has nowhere
  to say so, so it serves no shells.

`hk device grant /serve/shell <device>…` gives a command, and `--rm` takes it away.
Devices are named by name (`hk node name`) or peer ID, and the user's passphrase
opens the root key. `hk node invite --grant /serve/shell` gives one to the joining
device, using the root key the invite already opens. `hk device list` shows what
each device holds.

## Using them

- The first invite made by the owner of the main mesh (see [[Mesh#Joining]])
  creates the mesh's first grant, signed with the user's root key. It then gives
  `/mesh/machine` to every member, and `/mesh/user` to the user of every other
  account the node serves. For a mesh created before grants existed,
  `hk node grant init` does the same.
- After that, each invite gives the joining machine `/mesh/machine`. An invite with
  `--account` for another user gives that user `/mesh/user`. These are signed by
  the inviting device. A ticket carries the mesh's first grant and every grant (see
  [[Mesh#Joining]]).
- `hk node grant add <who> <command>…` and `hk node grant rm <who> <command>…` give
  and take away commands, identifying the recipient by peer ID. `hk node grant ls`
  lists who holds what.
- A daemon re-evaluates grants as they arrive. It lists as members exactly the
  machines that the grants say are in, only accepts and dials those, and closes
  connections to any others. A machine that's been removed is no longer counted as
  holding copies. Rosters (member lists) from other members are only heeded for
  machines that the grants say are in.
- `hk node forget` refuses to forget a machine that the grants say is in.
- `hk anchor share <anchor> <who> read|write|grant|all… [--for <d>]` gives a user
  commands on the acting user's view of an anchor, or, if `<anchor>` is a view
  belonging to someone else, on that view, where the acting user may pass them on.
  The share is permanent, or lasts for a while (`90s`, `30m`, `12h`, `7d`, `2w`).
- `hk anchor unshare` takes commands away. When taking write access, it names what
  `stands` of the user's sets.
- `hk anchor shared [<anchor>]` lists who holds what on views of anchors that the
  acting user owns or holds something on, and until when, if all of it expires.
- `hk anchor view <anchor> <owner>` prints a view's CID, which you can show, mount
  or set.
- Who may read and write each view is computed from the grants into the table
  `anchor_access`, and the sets that stand into `anchor_stood`. This happens when a
  grant is made on this node and whenever the daemon's grants change, so that the
  SQL queries that count sets can use the results.
- An account whose user doesn't hold `/mesh/user` isn't served to anyone: no machine
  is accepted as hosting that user.

## Sharing grants

Grants are exchanged between machines over the protocol
`/holokeep/grants/1.0.0`, a request-response protocol using the CBOR codec.

1. On connecting, and whenever its grants change, a machine sends each member
   `{mesh: CID, have: [CID]}`: the mesh's first grant, and every grant it has,
   together with what makes each one count. That includes the signatures on the
   grants, the certificates and revocations of the keys that signed them, and the
   certificates and revocations of every key that each user of the mesh has
   certified. The last part lets any machine identify a user's devices, whether or
   not it hosts that user.
2. The member answers `{blocks: [[CID, bytes]]}`: the blocks in that category that
   it has and the sender doesn't.
3. If the sender has some that the member lacks, the member asks for them in turn.

A claim is read only when it's sent. Listing CIDs reads none, because one signature
can cover everything an import claimed, which makes it megabytes long.

So a revocation, or a re-signing, spreads in the same way as a new grant. Only
claims that arrive under their own correct CIDs are stored. A machine belonging to
another mesh, or one without grants, answers with nothing. A machine that knows the
first grant but has no grants yet asks for them. A machine that joined before its mesh had grants, so
that no ticket told it the first grant, asks for the grants under the first one a
member names. It takes that grant as its mesh's only if its own user founded it, which
only their root key could do, so no member can put it in someone else's mesh.

Source: `src/claim.rs`, `src/grants.rs`, `src/store.rs`, `src/store/claims.rs`, `src/net/grants.rs`, `src/net/node.rs`, `src/net/mesh.rs`, `src/main.rs`, `src/mount.rs`.
