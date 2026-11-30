A node can give part of its storage space to peers on **Amino**, the public IPFS
network. This page describes what the node holds for them, how much, and what
limits it. How the node values copies for its own [[Mesh|mesh]] is described in
[[Replication as a Balance]]; this page is about the public's share alongside
that.

Everything here is built as described, except what's listed under
[[#Not decided]].

## Pull and push

The mesh and Amino work in opposite directions.

- **The mesh pushes.** How durable a copy should be reflects its owner's intent,
  so copies are sent to members until another copy would be worth less than the
  space costs them.
- **Amino pulls.** What a node holds for the public is what the public asks it
  for, counted on the node that's asked.

Demand isn't shared across the mesh, because what's wanted from one member says
nothing about what's wanted from another, which may be somewhere else in the
world. Nothing held for the public is handed off or pushed to another member. It
spreads only by being pulled: a node that's asked for it would fetch and hold it
(by relaying others' requests, which comes later).

A node doesn't try to look after any particular public block. How many others
provide a block isn't a factor, and the node doesn't ask. Asking would reveal to
the DHT (the network's distributed directory) or a router what the node holds, and
a block worth keeping will be kept by whoever wants it. Everyone should contribute
to the network's health, but no one is responsible for any single block. Public
content that the user wants for themselves is valued as `ℓ` (local value: what a
copy is worth to the node because it's used there), like anything else they use.

## Credit

**Credit** is what a peer is worth when it asks for a block, based on what it has
given this node compared with what it has taken; see [[Claims#Amino]]. A
stranger's credit is the prior (the starting assumption), which equals the
`cooperative` setting. So a node that gives a fifth of its space to the public
gives strangers a fifth of the weight of a peer that only gives.

## The share

`cooperative`, in the [[Configuration]], is the share of the node's capacity
(the most it intends to store, every volume's capacity added up) that's given to
the public, written as `"20%"` or `0.2`. It's 10% unless set. The share is taken
out of the capacity, not added to it, so the amount stored never exceeds the
capacity.

Let:

- `C` be the capacity,
- `S` be the amount stored,
- `B = cooperative × C` be the share, and
- `P` be the amount held for the public.

Space then has a separate cost for each purpose:

```
c_public = P / (B − P)
c_own    = (S − P) / (C − S)
```

- When nothing is held for the public, `c_own` equals `p / (1 − p)`, as in
  [[Replication as a Balance]].
- When the share is full, the node's own copies have `C − B` of space available.
- While the public holds less than its share, the node's own copies may use the
  rest. Once the public holds more, the node's own copies are the ones that give
  way, because their cost grows without limit as the disk fills.

Neither purpose leaves space idle that the other would use.

The share is one share of the whole node, whichever volumes its copies are on:
copies held for the public aren't about durability, so a public leaf goes on
whichever volume costs least, as any new leaf does. `c_own` is worked out for
each filesystem the node's volumes are on, with its own `C`, `S` and `P` (see
[[Replication as a Balance#Choosing a volume]]).

## What's held for whom

Each leaf (a block holding file data) is weighed in turn. (Structure, the blocks
describing how data is organized, always counts as the node's own.) A leaf is:

1. **The node's own**, if `v + ℓ ≥ c_own`. Here `v` is what the copy adds to
   durability and `ℓ` is what it's worth because it's used here. This is the same
   test trimming applies (see [[Replication and Retention#Trimming]]).
2. Otherwise **the public's**, if `served ≥ c_public`, with both quantities
   counting the leaf itself. `served` measures how much the leaf has been served,
   weighted by the credit of those who asked, fading over the `ttl` (see
   [[Replication as a Balance#Local value]]).
3. Otherwise **dropped**. If it belongs to the mesh, it's handed to a member to
   which it's worth more, as usual. If it's only the public's, it's simply
   deleted.

So a leaf only counts against the public's share when its value to the node and
mesh wouldn't keep it but its value to the public does. A block that the node uses
and the public also wants costs the share nothing.

Some examples at the default setting:

| Demand for a leaf | `served` | Held while the share is less than |
|---|---|---|
| Served once per `ttl` to strangers | about 0.1 | a tenth full |
| Served daily to ten strangers | about 7 | seven eighths full |
| Asked for daily by a peer that gives as much as it takes | about 3.5 | seven ninths full |

This is the same exchange rate as for `ℓ`: one use per `ttl` is worth as much as a
copy at half full.

### What's looked at first

Trimming doesn't weigh every leaf each time. It takes a random sample and looks
first at the leaves that are least wanted here, where what's wanted is `ℓ` plus
`served`. The two can be added because they're in the same units: a use per `ttl`
and a serve per `ttl` from a peer of full credit are worth the same. So one order
serves both kinds of copy, and when the share is over-full, the least-asked-for
leaves are the first to go.

The order only matters while trimming catches up. Each leaf is kept or dropped by
comparing it with the current cost, so any order ends in the same place. If
trimming later becomes a trickle that weighs leaves picked at random, with no
order at all, it would end in the same place too, only more slowly under pressure.

## How long it's held

Data fetched from Amino that nothing keeps is *condemned* (marked for deletion)
once garbage collection looks at it, and deleted after the grace period of a week
(see [[Replication and Retention]]). When someone asks for a block, that protects
it from collection with a **lease**, stored with the block in the `uses` table. A
block that was condemned and then receives a lease is pardoned.

```
lease = max(lease, now + credit × ttl)
```

A request sets the lease to expire after a period proportional to the asker's
credit, counted from now, if that's later than the current expiry. It never adds
time on top. At the default settings:

| Who asks | Lease lasts about |
|---|---|
| A stranger | 17 hours |
| A peer that gives as much as it takes | half a week |
| A peer that only gives | a week |

The user's own fetch also gets about a week, because the user asks with a credit
of one. A burst of requests, or a hundred strangers invented for the purpose, buys
no more time than a single request. To hold a block longer, someone has to ask for
it again before the lease runs out.

Collection skips a block whose lease hasn't expired. Once it has expired, anything
that nothing keeps is removed as usual. Structure gets leases just as leaves do,
so a DAG that the public asks for stays whole. Only leaves count against the share,
since structure is small.

Only data that can be served can be leased: something fetched with `--private`
isn't served, and asking for data that isn't here creates no lease (fetching on
behalf of others, relayed requests, comes later). The lease is stored separately
from the `holdings` table, because `holdings` also records which repo a block
belongs to, and therefore what that account may read.

The lease records how *recently* a leaf has been asked for, while `served` records
how *much*. A leaf with a lease is still weighed in the share by comparing
`served` with `c_public`, and when space is short, the least asked-for blocks go
first.

## What it guards against

- **Fake demand.** Anyone can create new peer IDs at no cost, which is why a
  stranger's weight is low. At most, invented demand can occupy the public's share:
  it can't crowd out the node's own copies or its cache, only other public leaves.
  Nor can it hold a leaf for long, because a lease is set rather than extended.
- **Probing what's kept.** Once a leaf can be kept because the public wants it,
  finding that it's still present reveals less about the user. So the share
  shouldn't be so small that it makes no difference. Someone who floods the node
  with demand to observe what gets dropped only affects the public's share.
- **Load.** How much is served, and how fast, is limited by Bitswap (the block
  exchange protocol) according to credit, not by the share. The share concerns
  storage space, not bandwidth.

## Counting it

Which leaves count as the public's changes as costs change. So when trim weighs a
leaf, it marks it, in the `public` column of `uses`. `P` is the total size of the
marked leaves whose leases haven't expired, added up the same way as the total
amount stored. A mark is only as current as the last time trim examined that leaf;
trim corrects marks as it samples.

`hk node status` reports how much is held for the public, out of what share, and
what space costs there. A trim reports how many leaves it held for the public.

Source: the costs and what's held for whom, `src/net/trim.rs`; the
lease, `served` and the marks, `src/store/uses.rs`; leases held from
collection, `src/net/collect.rs`; credit, `src/net/credit.rs`.
