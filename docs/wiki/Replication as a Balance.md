This page explains how a node decides whether a copy of a block is worth
having. There's no fixed number of copies set in advance. Instead, each block's
copies settle at the point where the value of one more copy equals the cost of
the space it would take. When space is plentiful, it fills with extra copies,
and the space is given back as it's needed. How copies are found, sent and
dropped is described in [[Replication and Retention]].

One part isn't built yet: estimating `q`, the chance of losing a copy. For now
`q` is whatever the setting `copy-loss` says, 0.1 by default.

## Cost

A node's **cost** of space is the odds of it being full:

```
c(p) = p / (1 − p)
```

Here `p` is how full the volume holding the copy is. It's the amount stored on
the volume divided by the volume's capacity, which is always stated (see
[[#Choosing a volume]] and [[Configuration]]).

The cost `c` is 1 when the node is half full, 9 at 90% and 99 at 99%, and it
grows without limit as the node fills up. This replaces *watermarks* (fixed fill
levels that trigger action): there's no particular level at which a node starts
or stops trimming. Space just gets steadily more expensive.

Both cost and value are measured per byte, so the size of a block cancels out.

## The value of a copy

A copy's **value** is how much it reduces the chance of losing its block, in the
same units as cost. Assume that within a given time window, each copy is lost with
the same probability `q` (see [[#Failure rates]]), independently of the others.
Then a block with `k` copies is lost with probability `q^k`, and its `k`-th copy
reduces that probability by `q^(k − 1) × (1 − q)`. That reduction is multiplied by
`I`, a weight for how much the block matters:

```
v(k) = I × q^(k − 1) × (1 − q)
I = 1 / (q^(n − 1) × (1 − q))
```

which simplifies to

```
v(k) = q^(k − n)
```

Here `n` is the block's **copies** setting: the `copies` of a [[Claims|keep]]
that applies to it, or otherwise the node's own setting (`--copies`).

The weight `I` is chosen so that a block's `n`-th copy has a value of exactly 1,
which equals the cost of space to a node that's half full. So `n` isn't a number
of copies to maintain. It's the number of copies a block settles at, on average,
while nodes are half full. A block settles at more copies where space is
plentiful, and fewer where it's scarce.

A node drops the `k`-th copy once `c > v`, which is the same as `p > v / (1 + v)`.
With `q` = 0.1:

| copy, of n = 2 | value | worth keeping till the node's past |
|---|---|---|
| 2nd | 1 | 50% |
| 3rd | 0.1 | 9.1% |
| 4th | 0.01 | 0.99% |

Similarly, a block with `n` = 3 keeps its 2nd copy until a node is 90.9% full.

### What counts as a copy

A copy is counted twice, once against each of two losses (see [[#Bits and
access]]):

- `k_volume` is the number of **volumes** holding the block. A volume that two
  members share, such as a network storage device (NAS) that both mount, counts
  once.
- `k_node` is the number of **nodes** that can reach a copy, each once, however
  many of its volumes hold the block.

A copy's value is half what it adds to each count:

```
v(copy) = ½ q^(k_volume − n)   if its volume doesn't hold the block yet
        + ½ q^(k_node − n)     if its node can't reach the block yet
```

with `k_volume` and `k_node` counting the new copy. A copy on a new node and a
new volume adds to both, so it's worth `q^(k − n)`, just as in the table above.
While every node keeps one copy on one volume, the two counts are equal and
nothing differs from counting members.

The risks that volumes share (see [[Replication and Retention#Risks]]) aren't
counted here. Counting *tolerance* (how many risks must fail to lose a block)
instead would make a risk shared by every member, such as a common mount source,
make every copy after the first look worthless, even though each one still
protects against the failure of its own volume. Risks are for placement: a node
never puts two copies on one disk.

## Failure rates

**Not yet implemented**: for now, `q` is the value of `copy-loss`, or 0.1.

The plan is to estimate `q` from observed losses, starting from a prior (an
initial assumption):

```
q = (lost + 1) / (seen + 10)
```

This gives a prior mean of 0.1 that carries the weight of 10 observations, so
real observations outweigh it once there are more than that.

- One observation is one copy over one time window.
- The copy counts as lost if it disappeared from where it was without having
  been deliberately let go of. Deliberate removals (trims, collection and
  forgetting a member) are announced (`dropped`), and don't count.
- Only observations within the window count. The window is the lifetime of a
  sighting, `ttl` (7 days unless set; see [[Replication and Retention]]), so the
  estimated rate follows current conditions.

The setting `copy-loss` in [[Configuration]] fixes `q`. While it's set, `q` is
what it says. If it's removed, the last value becomes the mean of the prior, and
estimation continues from there. So setting it and then removing it resets the
estimate.

Each member weighs a copy by its own `q`, so members should agree on it. If one
member's `q` is far below another's, the one with the higher `q` adds a copy that the
other then finds worthless and drops. The copy moves rather than being added, and
neither is wrong by its own setting. The mesh scenario `lost` gives every member the
same `copy-loss` for this reason.

## Choosing a volume

A node keeps copies only on volumes whose capacity is stated, as `capacity` in
the volume's own `[volume.<name>]` section: `[volume.default]` for the repo's own
database and shards, and the volume's name for one added with `hk volume add`
(see [[Configuration#Volumes]]). A capacity is a size, or a share of the room on
the volume's filesystem, such as `"50%"`. No capacity is guessed, since only you
know how much of a disk is meant for holokeep. A new repo's config states
`"50%"` for its default volume. A volume without a
capacity takes no copies, and a node with no volume that has one won't start.

Each volume has its own cost, `c(p)`, worked out from its own fill and its own
capacity. Adding up a node's volumes into one capacity would hide a full volume
behind an empty one: a node with one full disk and one empty one would look half
full, though the empty disk could take a copy at no cost at all. Volumes on one
filesystem (the same device) do share one fill, against their capacities added
up, as the repo's own database and shards always have, since they fill the same
disk.

- **New leaves** go on the volume whose space would cost least with the leaf, of
  those with room for it. When two would cost the same, the first wins, the repo's
  own volumes first. Over time, this fills the node's volumes evenly. Structure
  always goes in the repo's own database, where it's queried. A leaf that's a
  range of a file imported in place stays a range of that file, which takes no
  room. With no capacity stated anywhere, as for a command run on a repo with no
  config, blocks go where [[Storage#Placement]] says.
- **What's offered** to other members is the volume where space costs least: its
  room, and how full it is. There's still one offer per block from each node, so
  nothing between nodes changes. The mesh chooses among nodes in the same way that
  a node chooses among its volumes.
- **Trim** weighs a copy against what space costs on the volume it's on. A copy
  on a volume that takes no copies is weighed as if that volume were full. A copy
  worth less than its space where it is, but worth its space on another of the
  node's volumes, is moved there, rather than handed off or dropped. No copy is
  added. The next trim doesn't move it back, since the copy is worth its space
  where it went, counted as stored there. A trim moves copies for about 100 ms,
  as long as a step of upkeep holds the node's loop, and leaves the rest as they
  are for the next one, neither handed off nor dropped. The copy is written
  before the transaction that records it, not inside it, since on a remote
  volume writing it is an upload, which every other writer would otherwise wait
  out (since 0.23.7; before, a trim moving blocks onto Google Drive held the
  database up to 86 s, and a node on it stopped once on "database is locked").
- **No two copies on one filesystem.** A copy doesn't move or go to a volume on
  the same device as another copy here, or on the same disk (see
  [[Replication and Retention#Risks]]).
- **Structure is copied, never moved.** Structure (UnixFS nodes, IPLD and
  claims) always has a copy in the repo's own database, which is the catalog's
  index. When no member will take another copy, an audit may make one on another
  of the node's volumes, as it does for leaves. Trim lets that extra copy go
  once it's worth less than its space, but never the catalog's own copy.
- **Claims go where what they're about goes.** When a block is copied to another
  of the node's volumes, the claims about it go too: keeps, tags, sets of an
  anchor to it, and the signatures and tombs about those. A dissolved claim
  goes as a small file named by its CID, or as a row where the volume is a
  database. They're a few hundred bytes, so they aren't weighed against the
  space. A catalog rebuilt from that volume alone then knows what's kept there
  (see [[Storage#Catching up between catalogs]]).
- **A volume another member mounts isn't this node's to trim.** Once another
  member has been seen holding copies on a volume, such as a NAS both mount, or
  catching up has found blocks there this node didn't put there, this node never
  lets go of copies there: removing the file would take the other member's copy
  too. The second is known before any sighting, which matters because thinning
  extra copies asks no one. A volume carried over from another machine counts as
  shared too, which only costs room. Trim also leaves alone a copy on a volume that a member
  says it holds the block on, before any sighting. Collection still removes what
  nothing keeps there, since it asks every member first.

The public's share (see [[Cooperation]]) stays one share of the whole node, of
every volume's capacity added up. Copies held for the public aren't about
durability, so it doesn't matter which volume they're on beyond what it costs. A
public leaf goes on whichever volume costs least, as any new leaf does.

## Bits and access

This replaced counting members (see [[#What counts as a copy]]), now that nodes
place copies on particular volumes (see [[#Choosing a volume]]).

A copy protects against two different losses:

- **Losing the bits.** A volume (a disk, or a cloud bucket) dies, and what was on
  it is gone for good. This is what `copies` is meant to guard against.
- **Losing access.** A node is switched off or can't be reached. The bits are
  still there, but nobody can get at them until it comes back. This is usually
  temporary, and much more common.

Counting members mixes the two up. A cloud volume that two nodes mount is one
copy of the bits but two ways to reach them. Two disks in one machine are two
copies of the bits but only one way to reach them.

So `k` is two counts. `k_volume` is how many volumes hold the block, and `k_node`
is how many nodes can reach a copy. A copy's value is half the sum of what it adds
to each:

```
v(copy) = ½ q_volume^(k_volume − n)   if its volume doesn't hold the block yet
        + ½ q_node^(k_node − n)       if its node can't reach the block yet
```

Here `k_volume` and `k_node` count the new copy too. The halves keep `copies`
meaning what it did: a copy that adds to both counts is worth what one copy was,
so a mesh of machines with one disk each behaves exactly as before. There's no
rule saying which kind of copy is preferred. The preference comes from the sum:

- **A copy on a new node, on a new volume**, adds to both counts, so it's worth
  the most. A block gets these first, for as long as some node can afford one.
- **A second copy on a node that already holds the block**, on another of its
  disks, adds only to `k_volume`, so it's worth half. It protects the bits but not
  access, so a block settles for this when no other node will take it. An audit
  that finds no member a copy would be worth its space to makes one here instead,
  on the cheapest of the node's other filesystems where it's worth its space, and
  never on a disk that already holds a copy. Trim weighs such a copy on its own,
  by what it adds to `k_volume`, and lets it go without asking anyone once it's
  worth less than its space, since the node keeps its other. An audit decides
  on such copies for about 100 ms at a step, and the rest as their blocks come
  up again; the copies themselves are made by the node's "copying here"
  thread, which the audit hands them to (since 0.24.9: made on the node's
  loop, through rclone to a Drive volume, they held it for seconds while
  members' wants waited). One handed and not yet made when the node stops is
  handed again by the block's next audit. The block and the claims that go along with it
  are written before the transaction that records them (since 0.23.9; before,
  the claims were written inside it, and an audit on a node with a Google
  Drive volume held the database for minutes). So is a leaf put where space
  costs least, as by a push, since 0.23.12: blocks pushed to such a node
  were uploaded one at a time with the write lock held, up to 28 s a push.
  Since 0.23.14 a push's leaves bound for one volume are written there
  together, eight in flight on a flatfs volume: through rclone to Drive,
  about eight times as fast as one at a time. Since 0.23.15 that writing
  is done apart from the node's own thread: answering a push begins with
  the blocks checked and placed (`begin_push`, `Catalog::start_putting`),
  which leaves what's slow to write to an `Upload` holding only the
  stores' directories, never the catalog; a blocking thread runs it, and
  once it's back the node records what was written and answers
  (`finish_push`). Meanwhile the node goes on with everything else. A
  node that stops before then leaves the blobs written but unrecorded,
  found by the next catch-up, as their shards' stamps changed.
- **A node that mounts a shared volume that already holds the block** adds only to
  `k_node`, and takes no new space. It costs nothing, so it's simply counted.

### Two failure rates

`q_volume` and `q_node` shouldn't be the same number, because nodes go offline
far more often than disks die.

- **`q_volume`** stays `copy-loss`, a stated value. Disk deaths are too rare to
  estimate well (see [[#Failure rates]]).
- **`q_node`** is measured. Nodes going offline is common, and each node sees it
  happen, so `q_node` finds its own level, with no setting:
  - For each member of its mesh (clients don't count, as their copies don't), a
    node counts the time it has watched the member and the time it couldn't
    reach it. Both counts fade by a factor of `e` over the `ttl`, as uses do, so
    the measure follows how things have been lately.
  - `q_node` is the share of the watched time that members were away, over all
    of them. `copy-loss` is the prior, counted as one member watched for one
    `ttl`. So a new node starts where `q_volume` is, and its own watching
    outweighs the prior once it has watched a few members for about a `ttl`.
  - Only the time the node itself runs is watched. A gap of more than five
    minutes between looks, when the node was off or asleep, counts for no one.
  - "Away" means away from here: a member cut off from this node by the network
    counts, since that's the access this node would lose.
  - `hk node status` shows it as `node loss`.

`n` stays one setting for both counts until there's a reason to split it.

## Adding and dropping

A node makes two kinds of decisions about a block: an audit asks whether the block
is short of copies, and a trim asks whether the node's copy is spare. Each is a
single comparison of value with cost.

- **Adding.** A holder advertises a block if a new copy would be worth more to
  some member than the space costs that member: `v(new copy) > c(member)`. Among
  the members for which this is true, the one chosen has the highest *weighted
  rendezvous score* (a hash-based method that every node computes alike; see
  [[Replication and Retention]]), with weight `1 / c`, so emptier members are
  chosen proportionally more often.
- **Dropping.** A node drops its copy once the copy is worth less than the space
  costs on this node: `v(this copy) < c(here)`. As described in
  [[Replication and Retention]], the node first confirms with other members, and
  the lowest-ranked holder drops first. The last copy is never dropped.

Both comparisons count the block itself as stored. For adding, the cost is what
space would cost the member after it has taken the block. For dropping, it's what
space costs here, block included. Consequently, a copy that was just accepted
isn't worth dropping where it went, and a copy that was just dropped isn't worth
taking back. This prevents *flapping* (copies being repeatedly added and removed
at the boundary) without any extra setting.

A block with `k` copies stays at `k` while `c` is between `v(k + 1)` and `v(k)`.
That band spans a factor of `1 / q`. It provides the *hysteresis* (resistance to
switching back and forth) that watermarks used to provide. When several choices
are made within one audit, they take into account what has already been sent to
each member, since the offers that members answered with predate those sends.

The number of copies a block settles at is approximately:

```
k* ≈ n − ln c / ln (1 / q)
```

In words, each time the odds of being full grow by a factor of `1 / q`, there's
one copy fewer.

Together, the two rules move blocks from fuller nodes to emptier ones. A copy on
a node that has filled past the copy's worth gets dropped while a copy on an
emptier node is still worth adding. A last copy, which is never dropped, is handed
to an emptier node first, as trimming's hand-off does (see
[[Replication and Retention#Handing off]]).

## Local value

Besides adding durability, a copy is also worth something to the node that holds
it: it saves the node from fetching the block again. This is the block's **local
value**, `ℓ`. The value of a copy on a given node is therefore:

```
v_here(copy) = v(copy) + ℓ(node, store, block)
```

`ℓ` doesn't decrease when more copies exist elsewhere. So a node keeps what it
uses, as a cache, however well replicated it is, and its copy still counts toward
durability. How `ℓ` is determined depends on the store the block is in (see
[[Storage]]):

- **Structure** (UnixFS nodes, IPLD and claims) is kept wherever it's linked to
  anything the node holds, as now, so that the node can answer backreference
  lookups and queries itself. It's always worth keeping, whatever the block.
- **Leaves** (raw blocks and files in the sharded store) are worth as much as
  they're used. `ℓ` is the count of uses of the block on this node, where each use
  fades by a factor of `e` over the `ttl`. So a block read at a steady rate is
  worth roughly the number of times it's read per `ttl`. A block read once per
  `ttl` (a week, by default) is worth keeping until the node is half full. One
  read daily is worth keeping until the node is seven eighths full. And once space
  costs more than a block's value, it isn't kept for its local value.

### What counts as a use

A **use** is a read of a leaf on this node for the node's own purposes: through a
mount, with `hk cat` or `hk get`, in a CAR export, or through the gateway. Reading
a block to serve a mesh member or an Amino peer, or to audit it, isn't a use.
Serving members is what durability already accounts for, and demand from Amino
peers is a different kind of value, counted separately (see below). If the same
process reads a leaf again within a minute of the last recorded use, it doesn't
count as another use. So a file that's read twice at the same time counts as one
use of each of its leaves.

### Served to the public

Blocks served to peers on Amino (the public IPFS network) are counted alongside
uses, in a separate value called `served`. Each serve adds the asking peer's
*credit* (how much it's worth, by what it has given and taken; see
[[Claims#Amino]]), at most once per peer per minute, and the count fades over the
`ttl` as uses do. `served` measures public demand and is never mixed into `ℓ`.

It can hold a leaf that the node's own valuation wouldn't keep, within the share
of capacity that the setting `cooperative` gives to the public. The node's own
copies are weighed as if the data held for the public weren't there, using
`(S − P)/(C − S)` (`S` stored, `P` held for the public, `C` capacity), which
equals `p / (1 − p)` when nothing is held for the public. See [[Cooperation]].

### Where uses are stored

- Uses are stored in the catalog's database, one row per block, in the table
  `uses`. A row holds the block's local use count, its `served` value, both as of
  when it was last used, its lease, and whether it's held for the public (see
  [[Cooperation]]).
- Rows exist for leaves used on this node and for anything served. A block's row
  is deleted along with the block's last copy here, and a block that comes back
  starts again from nothing.
- Reads are noted in memory and written out every few seconds and when the catalog
  is closed. Until then, writing never waits for another writer: whatever can't be
  written now is written next time. When the catalog is closed there's no next time,
  so that last write waits for the lock like any other write. Otherwise a command
  such as `hk cat` would lose its reads whenever the node was writing as it ended.
- Uses are never sent to other members, which have no use for them.

## Cases worth knowing

- **A mesh filling up.** As all nodes fill, `c` grows without limit and the number
  of copies falls back toward one, with blocks that have the highest `n` falling
  last. A write fails only once no node has room.
- **Plenty of space.** Copies beyond `n` fill the space, and they're the first to
  go when the space is needed.

## Not decided

- **Said risks**: a node keeps two copies off one disk, a risk it finds, but
  risks you declare (a house, a cloud account) play no part in where copies go.
- **Where a block is placed.** Rendezvous hashing could use, instead of the block
  itself, the thing the block was placed as part of (the file made by an `hk add`,
  or a fetched DAG), so that a file's leaves end up together. Since a block may be
  part of several such things, this context would have to travel with the work (for
  example in a table of placements and blocks, or with an advert) rather than being
  derived from links. This needs its own discussion.
- **The exchange rate for `ℓ`**: currently, one use per `ttl` is worth as much as a
  copy at half full. The measured cost of fetching might be a better guide: a block
  that a member on the same network has is cheaper to do without than one that only
  a gateway across the world has.
- **Many nodes.** Weighted rendezvous hashing computes one hash per candidate, and
  adverts go to every member, each of which answers. With thousands of nodes, a
  block's candidates would instead be the few nodes closest to it by hash, found
  through a DHT (distributed hash table), with offers gossiped in coarse buckets.
  The rules on this page would apply unchanged among those candidates.

Source: `src/balance.rs`, with its use in `src/net/durability.rs` and
`src/net/trim.rs`; `src/store/room.rs` for choosing a volume; `src/net/presence.rs` for `q_node`;
`src/store/uses.rs` for local value.
