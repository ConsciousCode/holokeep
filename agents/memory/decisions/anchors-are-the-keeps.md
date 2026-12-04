---
name: anchors-are-the-keeps
description: "accepted, all three phases done: anchors held till tombed beside keeps; keeps and anchors are holders whose reach, short of other holders, is kept as rows as blocks and claims arrive; copies are the nearest keep's through holders; this answers wanted copies and collection without walking the DAG"
kind: decision
date: 2026-12-02
status: accepted
supersedes: "step 2 of balance-by-local-events (wanted copies stored per block)"
links: [refcounts-over-dag-walks, balance-by-local-events, anchors, history-is-a-reference, placement-units, fewer-moving-parts, collection]
from: 2026-12-01-trim-scans
modified: 2026-12-03
metadata:
  type: project
---

**The problem.** Keeps and their `copies` are a nonlocal policy: a keep
says something about everything below it, so each block's answer is a
walk up the DAG (`copies_wanted`, `visible_to_others`), and storing the
answer per block needs pushing every change down, with cycles through
anchors able to hold a value up after its keep is gone. The user: "it
seems like getting problems as a downstream consequence of keeps (and
copies) being a kind of nonlocal policy".

**Proposal.** Anchors become the only thing that holds blocks, and the
nonlocal part moves to the anchor graph, which sits on top of the block
graph and is small. The user: "you only need to walk the anchor graph
which sits on top of the full graph! With a non-hierarchical filesystem
I would also expect that to be relatively shallow."

1. **Anchors are keeps, live by construction.** An anchor is held until
   it's tombed, whether or not anything links to it. The user: "if we
   make anchors keeps then they're also always live by construction.
   The only way to get rid of them would be to tomb them - this is
   important to avoid needing to anchor everything on the root anchor
   which is provided for access convenience, where some files may more
   naturally be accessed by queryable metadata like tags." So no
   mark-and-sweep of anchors: cycles through anchors don't matter to
   liveness.
2. **Membership, (anchor, block).** The blocks an anchor's history
   reaches without passing through another anchor. Since history is a
   reference ([[history-is-a-reference]]), a set only adds: walk down
   from the new value, stopping at blocks the anchor already has (an
   unchanged subtree keeps its CID) and at links to anchors (recorded
   as anchor-to-anchor edges). The cost is the changed path and the new
   blocks, written at that moment anyway, not the whole subgraph.
   Blocks arriving out of order pass membership down to children, or
   take it from parents already here. Shrinking happens only on
   `hk anchor forget --before` or a tomb: rework that one anchor.
3. **`copies` stops at the nearest anchor.** A block's wanted copies is
   the most of its member anchors' effective copies: an index lookup.
   An anchor's effective copies is its own setting, else the most of the
   anchors linking to it, else the mesh default: worked out over the
   anchor graph alone, cheap to redo on any change. Inheriting matters
   because `copies=` rules make directories anchors of their own, and
   sub-anchors detached inside one should keep its count.
4. **Collection.** A block with no membership rows is collectable after
   the grace period, as now. At the block level the DAG is acyclic, so
   the count is complete; the "correction for anchors and claims"
   ([[refcounts-over-dag-walks]]) is item 1. The user: "nothing ever
   really gets collected unless it's tombed or over-replicated, but that
   was already (mostly) the case - modulo files being added without a
   keep."
5. **Users.** Liveness and visibility are per anchor, so
   `visible_to_others` is "a member anchor is another user's, untombed".
6. **Placement units** ([[placement-units]]) could take the member
   anchor as the unit: stable across commits, where a root isn't.

**`hk add`, and immutability.** The user, on `hk add` making anchors:
"a big weakness here because anchors are intentionally mutable, though
it could be mitigated by 'an anchor whose history never changes'
depending on what shape that takes. I'm thinking of Nayuki's suspicion
of mutable files. I guess anchors are really just inodes with
snapshots, and it might make sense for all files, mutable or not, to at
least start off as anchors because that limits changes to the
identities of directories. That might suggest a set of tools for
archiving directory subtrees by eliding the anchor indirections within
them."

**Keeps stay, as the immutable form.** The user, 2026-12-02: "what
we're really talking about is an ordinary IPLD object/file which is
immutable by construction that also happens to be kept. Mutability only
really matters when you reference the anchor itself, but I suppose if
you want a file to be immutable, you simply refer to its CID. So they
would be almost a dangling anchor that nothing references and nothing
updates? Even if it were updated the thing it anchored would remain."
So a `keep` is that anchor that never moves: holders are anchors and
keeps alike, and `hk add` keeps keeping. `hk anchor ls` wasn't viable
since the mount's auto-promotion anyway ("a design choice we'll probably
have to revisit later to ensure it's principled"); thousands of anchors
stay an open worry, not a blocker. "Anchors might end up replacing
placement units too." Views and shared anchors are to be revisited:
"different users having a separate mutable pointer is a headache, it's
another thing entirely for the history itself to be shared and
co-occurring. For it to be useful it couldn't just be the final set
claims either, you'd need CRDT magic."

**Phases.**
1. *Anchors held till tombed (done 2026-12-02).* `referenced` and the
   keep walks count any standing anchor (one with a set that counts) as
   holding what it is and was; `hk anchor rm` tombs every set, never the
   root anchor's. Mount points and links no longer hold an anchor up.
   No new claim kind: a tomb of each set, judged per user as now. On
   ender, 24 of 25 anchors were held already; one more is now.
2. *Membership per holder (done 2026-12-03).* `kept_reach (block,
   holder)` and `kept_edges (holder, child)`, in `src/store/claims/kept.rs`,
   mirroring the public units' reach. Holders are keep targets and
   anchors with a set that counts; views are walked through, not holders.
   Kept up on arrival, keep, set, sign and tomb (a tomb counts once
   signed, so a sign of a tomb shrinks); a change to who's authorized
   rebuilds all. What changed from the proposal: keep targets are
   boundaries too, so "the nearest keep says" holds per path; so whether
   a block's held climbs edges through keep targets, never into anchors.
   Walking keep targets whatever their keeps' liveness keeps a forged
   keep harmless; set roots are judged (any account or mesh user, or the
   set's own view), so a forged set adds nothing. On ender's copy: 155k
   rows, 32 holders, 28 edges, walked in under 2 s; the 831 non-claim
   blocks outside every reach were unheld by the old walk too, liveness
   ignored. `kept_for_acting` ~60 µs a block, `copies_wanted` ~200 µs,
   `visible_to_others` 1.6 ms → 150 µs.
3. *Vocabulary and docs (done 2026-12-03).* The wiki, README, help and
   comments say an anchor *holds* what it is and was, a keep holds what's
   fixed by its CID, and a keep of an anchor says how many copies;
   "a keep reaches" became "a keep or anchor holds". Stale since
   [[history-is-a-reference]], not this decision: the README said a
   watched path's old versions were collected after the grace period.

**Keeps and anchors, as the user put it (2026-12-03).** "keeps act as a
more explicit way to mark a file as kept than putting it under an anchor
which is explicitly mutable … a keep has no set option so that's not its
purpose. It would also help a lot with the massive increase in anchors."

**Frontiers removed (2026-12-03).** A keep's `beyond` never bounded
holding, only what had to be here to keep. The user: "I'm wary of
`beyond` as a concept because it seems like the kind of thing you set 4
years ago and forget about by the time you realize you needed a version
from 2 years ago. It's not quite against the rule about only letting go
of history explicitly, but it's also a footgun in that area. I would
just remove it for now." So `beyond`, `hk keep add --shallow` and the
`keep_beyond` table are gone (SCHEMA 17); a keep that carries one no
longer parses, and a repo holding one is refused till it's let go of
with an older build (ender had none).

**Open.**
- What holds an archived subtree once its anchors are elided: a keep.
- Shared anchors and views, to be revisited: membership over the union
  of histories meanwhile.
- A tomb is forever, and people may tomb anchors more lightly than
  keeps: say so plainly.
