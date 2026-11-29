How a node gives part of its space to Amino's peers: what it holds for
them, how much, and what it holds back. Copies for the mesh's own sake
are weighed in [[Replication as a Balance]]; this is the public's share
beside them.

Built as below, save what's under "Not decided".

## Pull and push

The mesh pushes: a copy's durability is its owner's intent, so copies
are sent to members till they're worth less than space costs them.
Amino pulls: what a node holds for the public is what the public asks
of it, counted where it's asked. Demand isn't shared across the mesh:
what's wanted of one member says nothing of what's wanted of another,
which may be elsewhere in the world. Nothing held for the public is
handed off or pushed to a member. It spreads only by being pulled, a
node that's asked fetching and holding it (relayed wants, later).

A node doesn't look after any one public block. There's no term for how
many others provide a block, and no asking: that would tell the DHT or
a router what's held, and a block worth keeping is kept by whoever
wants it. Network health is everyone's to give to; any one block's is
no one's. What the user wants of public content for themselves is
`ℓ`, as anything else they use.

## Credit

What a peer's worth when it asks, by what it's given this node against
what it's taken; see [[Claims#Amino]]. A stranger's credit is the
prior, which is `cooperative`: a node giving a fifth of its space gives
strangers a fifth of a giver's weight.

## The share

`cooperative` in [[Configuration]] is the share of `capacity` given to
the public (`"20%"`, or `0.2`; 10% unless said). It's taken out of the
capacity, not added to it: what's stored never passes `capacity`. With
`C` the capacity, `S` what's stored, `B = cooperative × C` the share,
and `P` what's held for the public:

```
c_public = P / (B − P)
c_own    = (S − P) / (C − S)
```

With nothing held for the public, `c_own` is `p / (1 − p)` as now.
With the share full, the node's own copies have `C − B` to fill. While
the public holds less than its share, the node's own copies may use the
rest; once the public's held more of it, they're the ones that yield,
since their cost has no bound as the disk fills. Neither leaves space
idle that the other would use.

## What's held for whom

A leaf (structure is always the node's own) is weighed in turn:

1. **The node's own**, if `v + ℓ ≥ c_own`: what its copy adds to
   durability and what it's used here, as trim weighs now.
2. **The public's**, if not, while `served ≥ c_public`, each counted with
   the leaf: `served` is what's served of it, by the askers' credit,
   fading over the `ttl` (see [[Replication as a Balance#Local value]]).
3. **Let go of** otherwise: handed to a member it's worth more to, if
   it's the mesh's, as now; just let go of, if it's only the public's.

So a leaf counts against the share only when what it's worth to the
node and the mesh wouldn't keep it, and what it's worth to the public
does. A block the node uses and the public wants costs the share
nothing. One served once a `ttl` to strangers, `served ≈ 0.1` at the
default, is held while the share is under a tenth full; one served
daily to ten strangers, `served ≈ 7`, till it's seven eighths full; one
a peer that gives as much as it takes asks for daily, about 3.5, till
it's seven ninths full. It's the same rate of exchange as `ℓ`: a use a
`ttl` is worth a copy at half full.

## How long it's held

What's fetched from Amino and nothing keeps is condemned once
collection looks at it, and collected after its grace period, a week
(see [[Replication and Retention]]). Asking for a block holds it from
collection, by a lease kept with it in `uses`, and a block condemned
and then leased is pardoned:

```
lease = max(lease, now + credit × ttl)
```

A request sets the lease to its asker's credit's worth of time from
now, if that's later than it is; it never adds to it. A stranger at
the default buys about 17 hours, a peer giving as much as it takes
about half a week, one that only gives about a week, as the user's own
fetch does: the user asks with a credit of one. A burst of requests,
or a hundred strangers made up for it, buys no more than one does; to
hold a block longer, it has to be asked for again before the lease
runs out. Collection passes over a block whose lease hasn't; once it
has, what nothing keeps goes, as before. Structure is leased as leaves
are, so a DAG the public asks for stays whole; only leaves count
against the share, structure being small.

Only what's served can be leased: something fetched `--private` isn't
served, and asking for what isn't here leases nothing (fetching for
others is relayed wants, later). The lease is apart from `holdings`,
which is also whose repo a block is in, and so what they may read.

The lease is how lately a leaf's been asked for, `served` how much: a
leaf leased is still weighed by `served` against `c_public` in the
share, and space lets go of the least asked for first.

## What it guards against

- **Demand made up.** Peer ids cost nothing, so a stranger's weight is
  low, and the most made-up demand can hold is the share: it can't
  crowd out the node's own copies or its cache, only other public
  leaves. It can't hold a leaf long either: a lease is set, not added
  to.
- **Probing what's kept.** Whether a leaf is still here says less of the
  user once keeping it can be the public's doing too, so the share
  shouldn't be too small to matter. Flooding demand to see what's let go
  of reaches only the public's share.
- **Load.** How much is served, and how fast, is Bitswap's to limit, by
  credit, not the share's: the share weighs space, not bandwidth.

## Not decided

- **What's looked at first.** Trim samples by `ℓ`, least first; for the
  share, by `served`.
- **Per volume.** Once `capacity` is a volume's, the share is of each
  volume's, and which volume a public leaf goes on is placement's.

## Counting it

Which leaves are the public's changes as costs do, so trim marks each
leaf it weighs, `public` in `uses`, and `P` is the bytes of those marked
whose leases hold, summed as what's stored is. A mark is only as fresh
as trim's last look at the leaf, which it corrects as it samples.
`hk node status` says what's held, of what share, and what space costs
there; a trim says how many leaves it held for the public.

Source: the costs and what's held for whom, `src/net/trim.rs`; the
lease, `served` and the marks, `src/store/uses.rs`; leases held from
collection, `src/net/collect.rs`; credit, `src/net/credit.rs`.
