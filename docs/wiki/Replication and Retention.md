Replication and collection pull in opposite directions: one makes copies
until every block is safe, the other lets go of what's surplus or
unwanted. Both run as slow trickles rather than schedules.

How many copies are made and kept settles by a balance of each copy's
value against the cost of the space it takes, rather than at a count:
see [[Replication as a Balance]]. `copies` is what a block settles at
while members are half full.

## Risks

Each volume has a set of **risks**, things whose failure would take every
volume sharing them:

- `disk:` each physical disk under the filesystem, found through sysfs
  past partitions, LVM, RAID and encryption, by WWID or serial number.
  A mirror's disks are one risk.
- `host:` the machine (by machine id), for internal disks.
- a mount source (`nfs4:server:/data`) for filesystems on no disk.
- `volume:<label hex>`, the volume itself, always.
- anything said by hand: `hk volume risk add <volume> home`.

A block's **tolerance** is how many risks would have to fail to lose
every copy: the smallest set of risks touching every copy. Copies on
one disk, or in one house, count as one.

## Durability

Each node audits what it holds and advertises (see [[Mesh#Protocols|protocols]]) the blocks another
copy of would be worth more than space costs the member it costs least,
as members last said, with the replicas it knows of.

A block's **target** is what its keeps say. Walking up from it, by links
and from anchors' values to the anchors, each path stops at the first
block or anchor a [[Claims|keep]] targets; that keep's `copies`, or else the
mesh's (`hk node run --copies`, default 2), is the path's target, and
the block's is the most of any path. So a nearer keep says over a
farther one for what's under it (`hk keep add --copies 1` on what's
made again easily), and a block shared with something more precious is
as safe as that. What no keep reaches has the mesh's. Every member answers with what it holds of those
(correcting the advertiser's belief, both ways) and an offer: its
volume's risks, its room and how full it is.

If another copy is still worth having, a member is chosen by **weighted
rendezvous hashing** over those holding none whose copy would be worth
more than space would cost them with it, a block's copies counted one
for each member holding one:

```
draw(key, peer)  = (u32_be(sha256(key || peer_id_bytes)[0..4]) + 1) / (2^32 + 1)
score(key, peer) = -weight / ln(draw)
weight           = 1 / cost, with the block and what's been sent it this audit
```

The highest score wins, and the block is pushed there. The same hashing,
unweighted, over the block's holders picks which holder is responsible
for it, so holders auditing at once send each block once. Every node
computes the same answer without coordinating. A target that doesn't
keep what it's sent is passed over for the next.

**Sightings** (beliefs about others' copies) are kept apart from the
node's own placement, expire after `ttl` (a week unless set; see
[[Configuration]]) by the node's own clock unless the peer has stayed
connected, and are refreshed by advertising a block once its sightings
pass half their life. So `ttl` is how long a member may be away before
what it holds is copied again elsewhere: a laptop that's away for a
fortnight wants one longer than that, or its copies are made again
while it's gone and trimmed when it's back. The trickle samples every
block about eight times in a sighting's life, so a shorter `ttl` audits
more each tick.

**The audit trickle.** Each tick audits what arrived since the last plus
a random sample, sized so every block comes up about every 21 hours. A
tick that makes copies halves the interval (down to 2 s); a calm one
stretches it by a quarter (up to a minute); membership changes snap it
back. Intervals are jittered by a fifth.

## Checking

`hk block where <cid>…` says where each block's copies are: each copy
here, with its volume's risks; each copy on another member, with when
it was seen and its risks; its target and whether a keep sets it; and
its tolerance, naming the risks every copy shares when one failure would
lose them all.

`hk dag health <cid>` sums up the DAG under a CID, walked as keeping
walks it (anchors to what they are now, keeps to their targets, nothing
that isn't here): blocks and bytes, the targets, the least and most
tolerance, what's below its target, what has no copy here or none
anywhere known, and, for each set of risks that one failure would lose
blocks to, how many and how much. `hk fs stat --copies <path>` adds the
same for what's at a path (see [[Mount]]).

What other members hold comes from the running node. By default it's
what they've been seen holding, so nothing's asked. `--ask` has the node
ask each connected member hosting the account about the blocks it hasn't
been seen with lately (in the second half of a sighting's life), and
`--ask-all` about all of them. The question is an advert, which a member
answers with what it holds and does nothing else for, so a member of an
older build answers too. Answers become sightings, both ways, of what
this node holds, and only "has it" is cached: a member without a block
could get it any time, by any means, so it's asked again next time.
Members not connected are shown from their sightings. Without a node
running, only copies here are counted, and asking is refused. A client's
own copies are a cache, so they don't count.

A copy's being held is all this says. Whether its bytes are still whole
depends on the storage: a mirror looks after itself, and the audits'
sampling catches the rest in time.

## Trimming

A node lets go of a copy here once it's worth less than the space it
takes, as [[Replication as a Balance]] weighs them: every 30 s, of a
sample, and again at once after a trim that let go of anything. Only
leaves in its own stores go, never structure, never ranges of files
imported in place, and never the last copy of anything. Before letting
go it asks every member what it holds *now* (`trim`), and only what's
still worth less by the answers goes. A member about to let go of the
same block refuses unless the asker ranks below it by the holders'
rendezvous order, so the lowest-ranked goes first. What's let go is
announced (`dropped`), and members forget their sightings and audit it
soon.

A leaf read here, through a mount or `hk cat`, is worth what it saves
fetching it again besides what its copy adds to durability, so what's
used here is kept as a cache however many copies there are (see
[[Replication as a Balance#Local value]]).

What's looked at first is what's worth least for being used here: each
trim takes a random sample twice its size and looks at the half used
least, by that same count, never used first. So what a node holds
settles into what's wanted of it, with no age to set, and it's
remembered across restarts. What's served to Amino's peers isn't
counted, so a node serving the public keeps no more of what they ask
for than of anything else; that's a value of its own, still to be
designed.

A node's `capacity` (`--capacity`, or `capacity` in [[Configuration]]) is the
most it means to keep: how full it is is what's stored over that, and
nothing's taken past it. With none, it's what's stored over what's
stored and free together, so a disk's other uses count only as they
take free space, and `hk node run` warns of it. So a laptop needn't fill
its disk for the mesh. With `capacity = "4G"` a node such as a relay holds
about as much as that makes worth it, keeping what's used most;
`capacity = 0` has it hold only what no other member can take.

## Handing off

What a trim would let go of, a member it's worth more to can take
first. A member's answer to an intent says where it would keep a block,
how much room it has and how full it is, as an advert's answer does; a
copy here is pushed to the member chosen as an audit chooses, one
holding none, and goes once that member says it kept it, so there are as
many copies as before: blocks move to emptier members whole, and a last copy moves to
one rather than staying where space is dear, or stays if none will take
it. Each trim hands off about 64 MiB. `hk node trim`, run by hand,
hands nothing off, letting go only of what can go now, weighed by what's
stored as it's run.

## Lost blocks

A `lost` [[Claims|claim]] reports a block couldn't be found as of a time.
It's a report, not a verdict: only a block that isn't here is lost, so
one that turns up, by any means, including the same bytes being added
again, ends it with nothing to retract. Only claims that count, as any,
are heeded, so a stranger can't stop anything being looked for.

- **Reading.** A mount asks members for a lost block once an hour per
  thread at most, rather than on every read; `hk cat`, `hk get` and
  `hk dag fetch` ask whenever they're run. Failing, the error says it's
  been reported lost.
- **Keeping.** `hk keep add` keeps a DAG short of its lost blocks, as
  `--shallow` would, saying so, if those are all it's missing. A root
  that's lost itself can't be kept.
- **Making good.** A claim reaches members as any does: those holding
  what it's about want it, and others don't hear of it, so a member away
  hears when it's back. A member's audit takes up lost claims it's newly
  seen, once each time the node starts, if it holds what they're about,
  so what's short of copies is copied on. A `keep --copies 1` it holds is
  at its target, so isn't pushed. A member getting the block only after
  it's heard nothing tells no one, but asking for it fetches it.

`hk lost scan` finds what to report. A candidate is a block with a
`holdings` row and no copy recorded here, that a block or claim here
refers to. Collection deletes the holding as it lets go, so what's left
went some other way: a file imported in place changed, say. Candidates
are fetched through the running node. What no member has is reported, one
claim each, unless any known member is away, when it only lists them. A
repo with members needs its node running; one with none needs nothing. A
reference counts even if it's only a version in an anchor's history.

A running node scans likewise 10 minutes after it starts and then daily,
unless `--no-lost-scan` (`hk node scan-lost` says now), and `hk node
status` says how many are lost. `hk lost add` reports by hand, whatever's
known, and `hk lost rm` tombs reports. `hk lost ls` lists what's reported
and isn't here.

## Garbage collection

A block is **condemned** when nothing here references it: no structure
links to it and no counting [[Claims|keep]] reaches it. Tags don't keep things; a
tomb's link is the opposite of a reference; claims are never collected.

Everything an anchor has been is referenced, each value of a `set` that
counts, while a keep targets the anchor, or while a block here links to
the anchor: an IPLD link
(`{"/": "bafyqag…"}` in dag-cbor, a PBLink) or a **mount point** (see
[[Anchors and Names#Mount points]]), which is indexed as a link from its
block to the anchor. Claims don't count, as a `set` links to its own
anchor. A keep reaches through any of these links, and when the block
linking goes, what the anchor is and was is condemned in the same
cascade. So nothing's collected for being old: what goes is what's been
explicitly let go of. Each account's root anchor is kept by a keep of its
own (see [[Anchors and Names#The root anchor]]), so everything the root
names, however deep, is kept, and that includes what it's ever named.

`hk anchor forget <anchor> --before <at>` lets go of the past: it tombs
the sets from before then, in one tomb, signed, with whatever they
replaced whatever their clocks say, since a set that's tombed stops
replacing anything. What the anchor is now never changes: its heads stay,
and if tombing would change them, nothing's done. `--dry-run` lists them.
What only those versions referred to is then condemned as above, a deleted
file or an anchor nothing else names among it, and goes a level at a time.
The tomb goes to members as any does, and they do likewise with theirs.

The node asks every member whether a keep of theirs reaches what's
condemned (`condemn`). A member that keeps it pardons it, as does a
reference arriving here. A condemned block goes only once:

1. it has been condemned for the grace period (`ttl`, a week unless set),
2. every member has answered since, keeping none of it, and
3. nothing here references it still.

What it linked to is then condemned as of when it was, so a DAG goes a
level per round of answers, the grace period after its root was condemned,
however deep. Blocks condemned together are answered for as a batch.
Condemned blocks aren't audited, and don't count as held when another
member trims. Keeping again what was tombed takes a new keep (`n` + 1).

`hk node collect` condemns everything unreferenced now and lets go of
what's due; `--no-collect` turns collection off.

Source: `src/net/durability.rs`, `src/net/check.rs`, `src/health.rs`, `src/net/trim.rs`, `src/net/collect.rs`.
