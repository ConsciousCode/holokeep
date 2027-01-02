This page describes how Holokeep copies blocks between the machines of a
[[Mesh|mesh]], and how it deletes copies. A *block* is a piece of data named
by its hash. The members of a mesh are the *nodes*.

Two processes pull in opposite directions. **Replication** makes copies until
every block is safe. **Retention** lets go of copies that are surplus or
unwanted, by *trimming* (dropping a spare copy of a block) and *collection*
(deleting a block that nothing needs). Both run as a slow, continuous trickle
of small steps rather than on a schedule.

The number of copies that are made and kept isn't a fixed count. It settles
where the value of each copy balances the cost of the space it takes (see
[[Replication as a Balance]]). The setting `copies` is the number a block
settles at while members are half full.

## Risks

Each volume (a place where a node stores bytes) has a set of **risks**: things
whose failure would destroy every volume that shares them.

- `disk:`: each physical disk under the filesystem. Holokeep finds these
  through sysfs (Linux's view of its devices), looking past partitions, LVM,
  RAID and encryption, and identifies a disk by its WWID or serial number. The
  disks of a mirror count as a single risk.
- `host:`: the machine (identified by its machine ID), for internal disks.
- A mount source (such as `nfs4:server:/data`), for filesystems that aren't on
  any disk.
- `volume:<label hex>`: the volume itself, which is always included.
- Anything you declare by hand, as in `hk volume risk add <volume> home`.

A block's **tolerance** is the number of risks that would have to fail to
destroy every copy of it. More precisely, it's the size of the smallest set of
risks that touches every copy. So copies on the same disk, or in the same
house, count as one.

## Durability

Each node regularly **audits** the blocks it holds: it checks how well copied
they are. It **advertises** a block to other members (see
[[Mesh#Protocols|protocols]]) if another copy of it would be worth more than
what space costs the member for which space is cheapest, judging by what
members last reported and by the replicas (copies) the node knows of.

### A block's target

A block's **target** is the number of copies that its [[Claims|keeps]] ask
for. (A *keep* is a claim saying to retain some data.) What a block is under is
looked up, not walked, from what each holder holds (see
[[#What each holder holds]]). It's determined like this:

1. Find each **holder** whose reach the block is in: a block a keep targets,
   or an anchor (a name whose value changes), which holds what it is and was.
   A holder's reach stops at other holders, so these are the nearest ones
   along each path up from the block.
2. A holder that a keep targets takes that keep's `copies`, or the mesh's
   setting if the keep gives none (`hk node run --copies`, default 2). A
   holder no keep targets, such as an anchor nothing keeps, takes what the
   holders whose reach links to it take, and so on up; one that nothing links
   to takes the mesh's setting.
3. The block's target is the highest of these.

A block in no holder's reach, one nothing keeps, isn't audited at all: it's a
cache, which [[#Garbage collection|collection]] will take, and worth no copies
elsewhere. `hk add` keeps what it adds; `hk add --copies 1` keeps it at that
count from the start, so it's never weighed by the mesh's setting first; and
`hk add --no-keep` leaves it a cache. The node only audits for keeps that
count for someone, whichever account they're for.

A friend's vault held in a [[Protected Meshes|protected mesh]] isn't audited by
the friend's node either: the owner's machines see to its copies (see
[[Protected Meshes#Holding for a friend]]).

So for the data under it, a nearer keep overrides a farther one. For example,
you can use `hk keep add --copies 1` on something that's easy to recreate. And
a block that's shared with something more precious is kept as safe as the
precious thing. An anchor inside another, such as a directory a `copies=` rule
made an anchor of its own, takes the count of the keep above it.

### What each holder holds

Each node keeps, for every holder, the blocks it reaches: what it links to,
however deep, whether the blocks are here or not, short of other holders,
which are kept as its edges. An anchor's reach starts from every value it has
had. A view of another user's anchor (see [[Anchors and Names]]) isn't a
holder: a reach goes through it to what that anchor has been.

The reach is kept up as things arrive, a holder at a time:

- A block arriving extends the reach of each holder it's in, through its
  links. Blocks may arrive in any order.
- A keep or set makes its target a holder, or grows it from the new value.
  Holders that reached through something that has just become a holder stop
  at it. History only adds, so this costs the changed part, not the whole
  tree.
- A tomb of a keep or set, which counts once it's signed, walks that holder's
  reach afresh. So does a change to who's authorized, which can change which
  sets count; that walks every holder's afresh. Who's authorized is kept in a
  table, and a repo checks it as it opens: if it's stale, as a build that
  works it out differently can leave it, it's worked out again and every
  holder walked afresh with it, since a walk made while it was stale counted
  too few sets.

A holder's reach always holds the holder itself, so one whose reach is missing
is found by that alone. Each day, with its scan for what's lost, the node walks
any holder that has none and says how many it found: there should be none. When
a user was named by a first event, most anchors on two machines went unwalked
this way. They held nothing, so what members had sent of them stopped being
the account's to read once its holding lapsed, a week later. 0.5.7 walks every
holder afresh once, on upgrade, for repos where that happened. The likeliest
cause is the stale table above, which until 0.5.8 was worked out again
without the walk.

Which sets an anchor's reach starts from is judged as it's walked: sets that
count for a user here or in the mesh, or in the view they're for, so a forged
set adds nothing. Whether a holder counts, and for whom, is judged when asked.
A block is held for a user if a holder counting for them has it in reach, or
one reaching that holder does, and so on, through keeps' targets but never
into an anchor: only an anchor's own sets hold it (see [[#Anchor history]]).

### Making a copy

Every member that receives an advert answers with what it holds of the
advertised blocks, which corrects the advertiser's beliefs in both directions,
and with an **offer**: the risks of its volume, how much room it has, and how
full it is.

If another copy is still worth having, a member is chosen to receive it. The
candidates are the members that hold no copy and for which a copy would be
worth more than space would cost them with the block included. A block's copies
are counted as one for each member holding one. The choice is made by
**weighted rendezvous hashing**, a method that lets every node arrive at the
same choice independently:

```
draw(key, peer)  = (u32_be(sha256(key || peer_id_bytes)[0..4]) + 1) / (2^32 + 1)
score(key, peer) = -weight / ln(draw)
weight           = 1 / cost, with the block and what's been sent it this audit
```

The candidate with the highest score wins, and the block is pushed (sent) to
it. In the formula for `weight`, the cost counts both this block and whatever
has already been sent to that member during this audit.

The same hashing, without weights, applied to the members that already hold the
block, picks which holder is responsible for it. So when several holders audit
at the same time, each block is only sent once. No coordination is needed,
because every node computes the same answer. If a chosen member doesn't keep
what it's sent, it's skipped in favour of the next.

### Sightings

A **sighting** is a node's belief that another member has a copy of a block.

- Sightings are stored separately from the record of the node's own copies.
- A sighting expires after the `ttl` (time to live; a week unless set, see
  [[Configuration]]), measured by the node's own clock, unless the peer has
  stayed connected.
- A sighting past half its life is refreshed by advertising the block when it
  next comes up in an audit.
- A sighting that runs out, or a member's being forgotten, makes each block it
  was a copy of **suspect**, to be audited at the next tick.
- Sightings are only of blocks the node holds. One of a block that isn't held
  isn't noted, and a block's sightings go when its last copy here does (a
  trigger on the node's record of its copies, since 0.24.10). Before, each
  run of expiry read every sighting to find those of blocks gone, and again
  to find those past their time, about half a second on miny each time,
  holding the database; now it reads only those past their time, by an
  index of when each was seen.

So `ttl` is how long a member may be away before the blocks it holds are copied
again somewhere else. For a laptop that will be away for two weeks, you'd want
a `ttl` longer than that. Otherwise its copies are remade while it's gone, and
then trimmed when it returns.

The trickle (below) comes round to every block about once during a sighting's
lifetime, so a shorter `ttl` means more auditing on each step.

### The trickle

Auditing and trimming are one trickle. At each tick of its timer, a node audits
the blocks that arrived since the previous tick, the blocks that are suspect,
and the next page of a walk through everything it holds, from the least used up
(see [[#Trimming]]). That page is weighed both ways: audited for a copy more,
and trimmed for one fewer when a trim is due. A trim takes first, up to half
its batch, the blocks held here that a member newly took a copy of, which may
have left the copy here spare. That queue is kept in memory and bounded, since
what it loses only costs space until the walk comes round.
A block is suspect once a copy of it elsewhere stops counting: a member let go
of it, the member was forgotten, or the member has been away past its
sighting's time. Suspects wait in the database, so a member that held many is
audited for a page at a time, and none are lost to a restart.

The walk is a check on what no event says, such as a copy lost by a member that
stayed connected without its saying. Its page is sized so that every block comes
up once in a sighting's life, about once a week by default, and a tick a trim is
due takes a whole trim's batch instead. Where the walk has got to is
kept in the database, so a restart carries on from there.

A tick runs on the loop that answers members, so while it runs, what they ask
waits. So a batch is only as big as fits in about 100 ms (since 0.23.0): a
trim's, at most 512, and an audit's arrivals, suspects and page, at most 256
each, are sized by how long a block took in the ticks before, half from the
last and half from those before it, and never fewer than 16. A slow disk or a
big database gets smaller batches, a fast machine bigger ones, with nothing to
tune. A page cut short of what the walk needs counts as leaving work for the
next tick, which then comes sooner, as below, so the walk still comes round in
time.

The time between ticks adapts:

- after a tick that made copies, or left arrivals or suspects for the next,
  the interval halves (down to a minimum of 2 s);
- after a quiet tick, it grows by a quarter (up to a maximum of a minute);
- when the mesh's membership changes, it snaps back;
- a trim due sooner than that brings the tick forward.

Each interval is randomly varied (jittered) by up to a fifth.

## Checking

`hk block where <cid>…` shows where each block's copies are:

- each copy on this node, with the risks of its volume;
- each copy on another member, with when it was last seen there and its risks;
- the block's target, and whether a keep sets it; and
- its tolerance. When a single failure would destroy all the copies, it names
  the risks that they all share.

`hk dag health <cid>` summarizes the whole DAG (graph of linked blocks) under a
CID. It walks the DAG the way keeping does: it follows anchors to their current
values and keeps to their targets, and ignores whatever isn't here. It reports:

- the number of blocks and bytes;
- the targets;
- the lowest and highest tolerance;
- how many blocks are below their target;
- how many have no copy here, or none known anywhere; and
- for each set of risks that a single failure would lose blocks to, how many
  blocks and bytes.

`hk fs stat --copies <path>` adds the same summary for the data at a path (see
[[Mount]]).

Information about what other members hold comes from the running node:

- By default, it reports what members have previously been seen holding, so
  nothing is asked.
- With `--ask`, the node asks each connected member that hosts the account about
  the blocks it hasn't been seen holding lately (that is, those in the second
  half of a sighting's life).
- With `--ask-all`, it asks about all the blocks.

The question is sent as an advert. A member answers an advert by saying what it
holds, and does nothing else in response, so even a member running an older
build answers. The answers update this node's sightings of the blocks it holds,
in both directions. Only the answer "has it" is cached, because a member without
a block could obtain it at any time, by any means, so it's asked again next
time. Members that aren't connected are shown according to their sightings.

Without a running node, only the copies on this machine are counted, and asking
is refused. A client's own copies are only a cache, so they don't count.

All this reports is that a copy is held. Whether the copy's bytes are still
intact depends on the storage underneath. A mirrored disk takes care of itself,
and the sampling done by audits eventually catches the rest.

## Trimming

A node **trims** (drops) a copy on its disk once the copy is worth less than the
space it occupies, as [[Replication as a Balance]] weighs them. It does this
for the trickle's page, a trim being due again by how much the last one found:
a trim gets as much of the node's time as the share of what it looked at that
it dropped or moved. One that dropped everything it looked at goes again at
once; one that dropped 3 of 100 waits 32 times as long as it took; none waits
longer than 30 s.

Only certain copies can be dropped:

- only **leaves** (blocks holding file data) in the node's own stores;
- never **structure** (blocks that describe how data is organized);
- never ranges of files that were imported in place; and
- never the last copy of anything.

Before dropping a copy, the node asks every member what it holds *now* (the
`trim` protocol), and drops only what is still worth less than its space given
the answers. A member that's also about to drop the same block refuses, unless
the node asking ranks below it in the holders' rendezvous order. So the
lowest-ranked holder drops its copy first. The node then announces what it
dropped (`dropped`), and members delete their sightings of those copies and
audit the blocks soon.

A leaf that's read on a node (through a mount or `hk cat`) is worth keeping
there for a second reason besides durability: it saves fetching it again. So
what's used on a node stays there as a cache, however many other copies exist
(see [[Replication as a Balance#Local value]]).

Trim looks first at the blocks that are worth least because they're little used
here. Trims walk through what's here from the least used up, a batch each, each
trim taking up where the last left off and starting over once it's been through
everything: first the blocks never used, oldest first, then the rest by how
much they've been used, with each use fading over the `ttl`. As a result, what a
node holds gradually settles into what's wanted from it, with no age limit to
configure, and every block is looked at once each time round, none twice. The
counts, and where the walk is, are remembered across restarts. Serving Amino's peers (peers on the public IPFS network) counts
toward the same order, weighed by their credit (see [[Cooperation]]).

To walk in that order without sorting, each block's row in the `uses` table
holds a rank beside its count: `ln(count) + at/ttl`, `at` being when the count
was last written. A count fading by `e^(−t/ttl)` ranks among others the same at
any time, so the rank is written only with the count, and an index on it is
never rewritten as time passes.

### Capacity

Each volume has a capacity, the most data the node intends to store on it:
`capacity` under `[volume.<name>]` in [[Configuration#Volumes]]. The repo's own
database and shards are the volume `default`, and a new repo's config gives it
`"50%"`, half the room on its filesystem; `--capacity` overrides it. A capacity
is a size, or a share of the room (what holokeep keeps on the filesystem plus
what's free there).

- How full a volume is equals the amount stored on it divided by its capacity,
  and nothing is accepted beyond it. Volumes on one filesystem share one fill,
  against their capacities added up.
- A volume without a capacity takes no copies, and `hk node run` warns. A node
  with no volume that has a capacity refuses to start. A capacity is never
  guessed, since only you know how much of a disk is meant for holokeep.

So a laptop doesn't have to fill its disk for the mesh's sake. With
`capacity = "4G"` for its default volume, a node such as a relay holds about as much as that capacity
makes worthwhile, keeping what's used most. With `capacity = 0`, a node holds
only what no other member can take.

### Pins

A *pin* says which machine holds a copy, whatever space costs it there (since
0.19.0): `hk keep add --on bubby <path>` keeps the path, as any keep does, and
names the machine, by its name in the soup's `machines/` (or its peer ID). The keep
says the machine's key, its node's, so a machine renamed holds what it held. On a
machine whose account signs with a key of its own (`<login>@<hostname>`, as on one
set up first, or after `hk device split`), a pin naming either key is its own;
until 0.20.0 only the account's counted, so a pin by the machine's name was held
nowhere there.

- The machine named fetches everything the pin keeps that it hasn't got, a batch
  of 512 blocks at a time, looking every 10 seconds, and never trims a copy of
  it. What a pin keeps is everything a keep would: an anchor's whole history, and
  anchors inside it.
- Elsewhere, copies settle by the balance as before, the pinned copy counted
  among them. So a pin says "at least here", never "only here", and with
  `--copies 1` the pinned copy may be the only one.
- A machine holds its pins in the order they came to it, while they fit within
  its capacity, every volume's together. One that won't fit beside those before
  it is refused: it holds nothing there, its copies are trimmed as anything else,
  its log says so once, and `hk keep ls` says `refused here`. So the pins a
  machine already holds come first, even as what they keep grows. Pinning on this
  machine, `hk keep add --on` refuses before signing anything; a pin on another
  machine is refused there.
- A pin's size is what's here of what it keeps, plus what isn't as directories'
  links to it say, with everything below it; a block nothing says the size of is
  guessed by what's here of the pin, or at 256 KiB while nothing is. So a pin of
  what's all elsewhere may be refused until enough of it is known to say it fits.
  Two pins keeping the same blocks each count them.
- With no capacity stated, nothing's refused. Only the account a node runs as
  holds its pins; other accounts it serves don't yet.
- A pin on a standing job's file says which machine runs it (see
  [[Jobs#Which machine runs it]]).

Tomb the keep (`hk keep rm`) to unpin. Builds before 0.19.0 don't read a keep with
`on` at all, so on those machines what only a pin keeps isn't kept.

## Handing off

Before a trim drops a copy, a member to which the copy is worth more can take it
over. This is a **hand-off**.

- When a member answers a trim's announced intention, it says where it would
  store the block, how much room it has and how full it is, just as in the answer
  to an advert.
- The copy on this node is pushed to a member chosen the way an audit chooses
  one, among members that don't hold it.
- This node drops its copy once that member confirms it kept the block, so the
  number of copies stays the same.

In this way, whole blocks move to emptier members. A last copy moves to an
emptier member instead of staying where space is expensive; if no member will
take it, it stays. Each trim hands off about 64 MiB.

`hk node trim`, run by hand, hands nothing off. It only drops what can be dropped
right away, judged by how much is stored at the moment it runs.

## Lost blocks

A `lost` [[Claims|claim]] reports that a block couldn't be found as of a certain
time. It's a report, not a verdict. A block only counts as lost while it isn't
here, so if it turns up by any means (including someone adding the same bytes
again), the report stops applying without needing to be retracted. As with any
claim, only lost claims that count are heeded, so a stranger can't stop a node
from looking for anything.

- **Reading.** A mount asks members for a lost block at most once an hour per
  thread, instead of on every read. `hk cat`, `hk get` and `hk dag fetch` ask
  every time they're run. If the block isn't found, the error says that it's been
  reported lost.
- **Keeping.** If the only blocks a DAG is missing are lost ones,
  `hk keep add` keeps the DAG anyway, and says so.
  A root that is itself lost can't be kept.
- **Recovering.** A lost claim reaches members the same way any claim does:
  members that hold what it's about ask for the claim, others don't hear of it,
  and a member that was away hears when it returns. Each time a node starts, its
  audit takes up the lost claims it has newly seen, once each, if it holds the
  blocks they're about. As a result, blocks short of copies are copied again. A
  block under a `keep --copies 1` that the node holds is already at its target, so
  it isn't pushed. A member that only gets the block after it has heard nothing
  further tells no one, but anyone asking for the block will fetch it.

- **Listing.** `hk lost ls` lists the blocks reported lost that something kept
  still reaches and that files there now are missing, with those files. It only
  counts those needed by nothing but older versions (`--all` lists them too), and
  those that nothing keeps any more.

### Finding lost blocks

`hk lost scan` looks for blocks to report.

- A **candidate** is a block that has a row in the `holdings` table but no copy
  recorded on this node, and that something kept still reaches. Collection
  deletes the holding when it lets go of a block, so a leftover holding means the
  block disappeared some other way: a file imported in place was changed, say, or
  trimming let it go because others held it. Those others may have lost it since,
  so a trimmed block is still looked for. Before 0.11.2, a link from anything was
  enough, including a report that the block was lost, even one since taken back. So a
  block that had rightly been let go of could be reported lost again and again.
- Blocks already reported lost that aren't here are looked for again, in case a
  report was wrong.
- The running node asks every connected member whether it holds each one, as
  `hk block where --ask-all` does. Nothing is fetched, so a scan doesn't undo a
  trim.
- A candidate is reported, with one claim each, only if every member asked
  answered and none holds it. A member that didn't answer (it timed out, or
  couldn't read its database) might hold it, so then nothing is reported. If any
  known member can't be asked, the scan only lists what it would report. That's one
  that's away, or one that has just reconnected and doesn't know yet whose blocks
  this node may ask about. Before 0.11.2, one that had just reconnected was taken as
  asked, and a server once reported 1,221 blocks lost that two such members held.
  This is judged for each batch of 512, so a member that drops out for a moment only
  costs the batches it missed.
- A member that has been away for a whole `ttl` (7 days by default) is **gone**, and
  isn't waited for (since 0.11.3). Otherwise one machine that died would stop all
  reports until someone ran `hk node forget`. The `ttl` is also how long a copy seen on
  another member is believed in, so by then no one counts that machine's copies
  anyway. Only time during which this node was running and watching counts, and any
  connection starts the count again, so a member that drops out often but comes back is
  still waited for. If every member is out of reach, this node is probably the one
  cut off, so it reports nothing. If a gone member returns with a block, the report is
  taken back.
- A report is taken back (tombed) once a member answers that it holds the block,
  even with another member away: that one could only hold it as well. Before
  0.8.16, a member away meant nothing was taken back either, and a node starting
  up scanned before its members had reconnected, then waited a day.
  Before 0.8.11, the scan fetched its candidates and counted a member that didn't
  answer as not having them, so a busy member could get a block reported lost
  while holding it.
- A repo with other members needs its node to be running. A repo without members
  needs nothing.
- A reference counts even if it's only from an old version in an anchor's
  history.

A running node performs the same scan 10 minutes after it starts and then once a
day, unless started with `--no-lost-scan`. `hk node scan-lost` runs one
immediately, and says what it started: how many members it's asking, about how
many blocks already reported lost, and which members are away. What the scan came
to (how many blocks it asked about, how many it reported lost, and how many reports
it took back) is in the node's log. It also looks up which blocks to ask about 512
at a time, and answers members in between. Before 0.11.1 it looked up all of them
first. With 110,000 blocks that took 45 s on a small server, long enough for the other
members to take it for gone and disconnect.
The node asks about 512 blocks at a time, one batch after another, and settles
each batch as it's answered. Before 0.8.16 it sent every batch at once: a
member takes some seconds to answer each, so with tens of thousands of reports
most batches ran past the minute a member has to answer. A member that timed out
on one batch then didn't count for any, so nothing was taken back, and nothing
said so. Each scan first forgets blocks recorded as ranges of kept files that
are gone (a file with no row in the shards' index and nothing at its path), so that
they count as not here, and the scan then finds them on a member or reports them. Before
0.8.10, rehoming a file whose only chunk was already a block in the shards deleted
that file and kept the ranges. `hk node status` says how many blocks are lost. `hk lost add`
reports blocks by hand, regardless of what's known, `hk lost rm` retracts
(tombs) reports, and `hk lost ls` lists blocks that are reported lost and aren't
here.

### Which files are affected

`hk lost ls` prints a line for each path in the soup that a lost block belongs to:
the block's CID (at a terminal, its [[Blocks and CIDs#Short names|short name]]),
when it was reported, the path, and a note if the path isn't what it was. Since 0.12.7 it leaves out the blocks whose paths all have a note, and
says how many there are, unless it's given `--all`.

| Note | Meaning |
|---|---|
| (none) | The block is part of what's at that path now, so that file can't be read whole. |
| `older version` | Something else is at that path now. Only an older version needs the block. |
| `gone since` | Nothing is at that path any more. |

Only the best of these is shown for each block: if the file is anywhere now, its
old paths are left out. A block with no path isn't part of anything that an
anchor has named, and is always listed.

The paths are found from the bottom up. Every version of a directory that ever
held the file links to it, so following every link up to the root would go
through every version of every directory above it. Instead, the search stops at
the nearest [[Anchors and Names|anchor]], because all the versions of a directory
share one name there. It then goes on from wherever that anchor is mounted, up to
the next anchor, and so on to the root. Each path found this way is then looked up
from the top, using what each anchor is now.

Adding a lost file again, from a backup or from anywhere else, is enough to get it
back: `hk add` with the same file gives the same blocks.

## Garbage collection

**Collection** deletes blocks that nothing needs. A block is **condemned**
(marked for deletion) when nothing here references it: no structure links to it,
no counting [[Claims|keep]] targets it, and no standing anchor is or was it (see
[[#Anchor history]]). Collection goes from the top down, so what's under a kept
or held block is referenced by it.

Note these cases:

- Tags don't keep things.
- A tomb's link to the claim it retracts is the opposite of a reference.
- Claims are collected by rules of their own; see [[#Collecting claims]].

### Anchor history

An anchor is a keep in itself: every value it has ever had (the value of each
`set` claim that counts) is referenced while the anchor stands, whether or not
anything keeps it or links to it. It stands till it's let go of with
`hk anchor rm <anchor>`, which tombs every set of it; then what it is and was is
condemned, unless something else holds it. A tomb is forever, so holding the same
thing again takes a new anchor. The account's root anchor can't be let go of.

This is so nothing needs naming under the root to be held: the root is there for
getting at things conveniently, and some things are better found another way,
such as by tags. Links to an anchor, an IPLD link (`{"/": "bafyqag…"}` in
dag-cbor, or a PBLink) or a **mount point**, a symlink to the anchor (see
[[Anchors and Names#Mount points]]), don't hold it up once it's let go of. They
still matter for how many copies are wanted, since an anchor no keep targets
takes the count of what links to it (see [[#A block's target]]).

So nothing is collected just for being old: only things that have been explicitly
let go of are removed.

### Collecting claims

A claim is about something: its targets. Once nothing it's about is left, the
claim has nothing left to say, so it's condemned and collected like a block. Why
keep a tag on a file you haven't had for years? A target is **gone** when this
node doesn't hold it and nothing here references it. A block that's referenced
but missing, a lost one, isn't gone, so the claims about it stay, including the
`lost` claim that reports it.

What each kind of claim is about:

- **Tags, keeps, `lost`, `same` and `public` claims** are about their targets,
  blocks or anchors. An anchor is gone once it's let go of: no set of it stands. A keep that counts
  references its own targets, so it stays until it's retracted; then its targets
  can go, and the keep with them.
- **Sets and `serve` claims** are about their anchor. While the anchor stands,
  its sets are its live history, which goes only when you say so (see
  [[#Forgetting history]] and `hk anchor rm`).
- **Tombs and signatures** are about the claims they retract or sign. Each goes
  once every claim it targets has gone here. A claim always travels with its
  tombs and signatures (see [[Claims#Semantics]]), so as long as a node holds a
  claim, it holds what retracts and signs it too.
- **`device`, `name` and `grant` claims** are about keys and access: who a user
  is, what a device is called, and who may hold what. They're never collected,
  and so neither are the tombs that revoke them.

A claim that's **retracted**, by a tomb that counts, is gone whatever it's
about, so forgotten history goes too. A tomb's signer can be revoked, which
brings back what the tomb retracted. Revoking it within the grace period
pardons the claim; after that, the claim has gone.

Claims follow the same steps as blocks: condemned, asked of every member,
collected after the grace period. A member answers that it keeps a claim if the
claim isn't collectable there by these rules. In particular, a member that still
holds a claim a tomb retracts keeps the tomb, so a tomb is never collected while
any member could still send the claim it retracts. When a block goes, the claims
about it are judged in the same cascade, as what it linked to is; and when a
claim goes, so are its tombs and signatures.

A signature that's collected leaves a small record of its place in its key's
chain: its CID, who made it, when, and the signature before it. Without that,
revoking the key would trust nothing signed before the one that went (see
[[Keys and Users#Revocation]]).

There can be a great deal to let go of at once, as after a week with the node
off, so it's done in turns of half a second, about two seconds apart, and the
node answers members between them.

### Forgetting history

`hk anchor forget <anchor> --before <at>` discards an anchor's old history:

- It tombs (retracts) the sets made before the given time, using a single signed
  tomb. It also tombs whatever those sets replaced, whatever their timestamps
  say, because a tombed set no longer replaces anything.
- It never changes the anchor's current value. The anchor's heads (current sets)
  stay, and if tombing would change them, the command does nothing.
- `--dry-run` lists the sets it would remove.

Whatever only those old versions referred to (for example a deleted file, or an
anchor that nothing else names) is then condemned as described above, and removed
one level at a time. The tomb travels to members like any claim, and they do the
same with their copies.

### The grace period

The node asks every member whether one of its holders, a keep or an anchor, holds
any condemned block (the `condemn` protocol; see [[#What each holder holds]]). A condemned block is **pardoned** if a member says it
keeps it, or if a reference to it arrives here. A condemned block is only deleted
once all of these hold:

1. it has been condemned for the grace period (`ttl`, a week unless set);
2. since being condemned, every member has answered, and none keeps it; and
3. nothing here references it even now.

An overlay's marks (see [[Mount#Writing: overlays]]) count as references here. A
block that a rename or hard link names from another anchor is therefore held until
the overlay is committed, even if the anchor it came from forgets it meanwhile.

When a block is deleted, the blocks it linked to are then condemned, dated from
when it was condemned. So a DAG is removed one level per round of answers,
starting one grace period after its root was condemned, however deep it is.
Blocks condemned together are asked about as a batch.

Condemned blocks aren't audited, and they don't count as held copies when another
member is trimming. To keep something again after its keep was tombed, you need a
new keep (with `n` + 1).

`hk repo trash` lists what nothing keeps, so what may be collected (since 0.12.4).
It names only the tops, which nothing else in the list links to: each with when it
was condemned, in seconds since the epoch, or `-` if it hasn't been yet, and the
paths it's had in the soup. `hk keep add` holds on to one. It covers what the
account itself put or had copied here, and leaves claims out, as they have rules
of their own.

`hk node collect` immediately condemns everything unreferenced and deletes
whatever is due. `--no-collect` turns collection off.

Source: `src/net/durability.rs`, `src/net/check.rs`, `src/health.rs`, `src/net/trim.rs`, `src/net/collect.rs`, `src/store/claims/kept.rs`.
