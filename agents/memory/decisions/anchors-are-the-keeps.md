---
name: anchors-are-the-keeps
description: "proposed: anchors replace keeps, live till tombed; copies stop at the nearest anchor and are inherited only across the anchor graph; an (anchor, block) membership table, kept up at commit, answers wanted copies and collection without walking the DAG"
kind: decision
date: 2026-12-02
status: proposed
supersedes: "step 2 of balance-by-local-events (wanted copies stored per block)"
links: [refcounts-over-dag-walks, balance-by-local-events, anchors, history-is-a-reference, placement-units, fewer-moving-parts, collection]
from: 2026-12-01-trim-scans
modified: 2026-12-02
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

**Open.**
- The shape of an anchor whose history never changes (a sealing claim?),
  and what holds an archived subtree once its anchors are elided.
- What becomes of `hk keep add <cid>` for someone else's DAG, Kubo-style
  pins, git import's refs and `--shallow` frontiers: each an anchor,
  with `hk anchor ls` good enough for many unnamed ones.
- Shared anchors seen through views, where users see different
  histories: membership over the union, views applied per anchor?
- Migrating existing keeps (11 on ender) to anchors.
- A tomb is forever, and people may tomb anchors more lightly than
  keeps: say so plainly.
