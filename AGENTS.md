# Notes for agents

Continuity between sessions working on holokeep: how the user likes to
work, what's been decided and why, and what's been learned the hard way.
The README says what holokeep is and where it's going; the wiki
(`docs/wiki`, a snapshot of the one in the soup) says how each piece
works. This is what neither says.

## Working agreements

- **Commit when green, and push.** Any time the checks below pass, commit
  with a descriptive message and push to `origin master`
  (`git push origin master`: the branch has no upstream set). No need to
  ask. Never commit a red tree, never force-push.
- **Never commit `IDEAS.md`.** It holds the user's own uncommitted notes.
- **Gate on exit codes, not on grepping output.** A `grep -E
  "FAIL|all passed" && git commit` chain once committed over a failing
  run, since the grep matched `FAIL`.
- **The checks:**
  - clippy in three configurations, all must be clean:
    `for f in "" --all-features --no-default-features; do cargo clippy --all-targets $f; done`
  - `cargo test --all-features`
  - `tests/mesh/run.sh [scenario...]`: rootless Podman containers; the
    whole suite takes about 10 minutes, so name the scenarios a change
    touches (`amino` for Amino work).
    **A flaky scenario is a bug until shown otherwise**: every one so
    far has been a real race with effects outside the test. Reproduce
    with `KEEP=1` in a loop till it fails, then look at the kept
    containers.
  - `tests/mesh/kubo.sh`: hk against real Kubo (needs `ipfs` on the
    PATH); for anything touching Amino.
  - `scripts/kubo-compare.sh`: for anything touching the importer.
  - `cargo install --path .` after each commit.
- **Never run `cargo fmt`.** The repo isn't rustfmt-formatted: lines are
  long on purpose, and fmt rewrites every file. It was run once by
  mistake and undone.
- **Lints are strict**: clippy pedantic and nursery are denied, as are
  `unwrap`, `expect`, indexing, unchecked arithmetic, `as` conversions
  and panics. Use `get`, `saturating_*`, `checked_*`, `?`. Functions over
  100 lines and structs with more than three bools are refused too.
- **Prose style**, in comments, docs, the wiki and commit messages:
  plain English that says what something is and does ("what's had of a
  gateway", "a fetch that's had nothing for 2 s"), no jargon where a
  plain word does, no marketing. Commit subjects read like
  `Amino: fetching as sessions, and where it's reached by AutoNAT`.
- **Keep the wiki current** when a protocol, format or command changes.
  It lives in the soup at `~/soup/wiki` (the user reads it in Obsidian:
  page names with spaces, `[[wiki links]]`, no H1, a `Source:` line; its
  "Style Guide" page has the rest). Edit it there, then
  `scripts/snapshot-wiki.sh` copies it into `docs/wiki`. **The soup takes
  some seconds to take in an edit**, so a snapshot taken straight after
  can be stale: wait, then check `docs/wiki` has the new text before
  committing.
- **README roadmap**: tick off what's done, one line each, saying how
  it's checked.
- **Schema changes** must keep old repos opening: add a fixture with
  `scripts/make-repo-fixture.sh <date>` and raise `SCHEMA` in
  `src/store.rs`.

## Running things

- The user's real repo is `~/.holokeep`, mounted at `~/soup`. Don't run a
  new build against it while their older daemon and mount run: views
  call functions the old build lacks, and edits stall. After
  `cargo install`, **tell the user to restart their daemon and mount.**
- The installed `hk` is in `~/.cargo/bin`, which isn't on the agent
  shell's PATH; use `./target/release/hk`.
- Throwaway nodes: a fresh repo under the scratchpad, with
  `HOLOKEEP_REPO=<dir>/repo HK_PASSPHRASE=throwaway`, listening on ports
  that don't clash with the user's (e.g. `--listen
  /ip4/127.0.0.1/tcp/4111 --amino /ip4/0.0.0.0/tcp/4115 --no-collect
  --no-lost-scan`). Start with `nohup setsid … & disown` (a plain `&`
  dies with the shell). Stop with an anchored pattern,
  `pkill -f "^(\./target/release/)?hk node run --listen /ip4/127.0.0.1/tcp/4111"`:
  a loose `pkill -f` matches the shell running it.
- The user's machines: **ender**, their desktop, behind a home NAT,
  where development happens; **miny**, a VPS (`relay = true`,
  `gateway = true`, `amino = true`) behind ufw; **theseus**. To update one,
  copy `target/release/hk` over and restart the daemon: no need to pull
  and build there.
- Ports: 4011 the mesh, 4015 Amino (TCP and UDP, for QUIC), 4014 the
  gateway (local by default). 4001 is Kubo's, nothing of hk's.

## Shell safety

- No `rm` on a variable path (`rm -rf "$E/repo"`): the safety filter
  blocks it, and the variable could be empty. Use fresh `mktemp -d`
  directories that need no removing, or spell out literal paths.
- Never put a delete in the same command as the selection that picks its
  targets. A `find … -exec test … -exec rm` once ran the user's own
  `~/bin/test` (always true) and deleted 39 directories instead of 13.
  List and count first, delete literal paths separately, and use
  absolute paths for utilities in `find -exec`.
- No privilege escalation without the user's explicit say: no docker
  group (rootless Podman instead), no scripted sudo doing real work.
  `sudo -n true` as a probe is fine.

## Design decisions, and why

- **Homeostasis over hyperparameters** (the user's founding principle,
  2026-11-27): lean into homeostatic, organic, cybernetic dynamics
  wherever possible, so the system settles by itself with as few knobs
  to tune as can be. Config is different: it's an explicit statement of
  the user's intent that can't be derived from what's actually wanted.
  So prefer forces that balance (memory pressure against replication
  pressure, say) over thresholds to set, and when adding a setting, ask
  whether it states intent or merely tunes a process that could find
  its own level.
- **Copies are a balance, not a count** (built 2026-11-28; the wiki's
  "Replication as a Balance"). Space costs a volume `p/(1−p)`, `p` what's
  stored on its filesystem over the capacities stated there (the node's
  `capacity`, once `target`, for the repo's own volumes). Stored + free
  for a node with none, the user's first choice, gave way on 2026-11-30
  to capacities always stated (see "Placement per volume"). A block's `k`-th copy is worth `q^(k−n)`, `n` its
  `copies`, `q` the chance of losing a copy (`copy-loss`, 0.1). Add
  where worth ≥ the member's cost with the block, drop where worth <
  cost here; both count the block as stored, which is what stops
  flapping. `k` is how many members hold a copy (a shared volume label
  once), not tolerance: with tolerance, a risk all members share (in
  the Podman tests every copy has `overlay:overlay`) made every copy
  past the first worth 0, so members dropped them and an offline member
  couldn't edit. Which volume a copy goes on is a later, local
  placement policy, and risk classes are out of the balance on
  purpose. Proposed (2026-11-30, the wiki's "Bits and access"): `k`
  split into `k_volume` (bits, permanent loss) and `k_node` (access,
  usually temporary; a cloud volume two nodes mount is one copy, two
  routes), worth summed so a new node on a new volume is preferred and a
  second disk is settled for, with no rule saying so (the user's
  "prefers k_node, settles for k_volume"). Cost per volume, a node
  offering its best value minus marginal cost, never a summed capacity
  (it hides a full disk behind an empty one); the public's share stays
  node-wide. `q_node` measurable from sightings, `q_volume` stays
  `copy-loss`. Built in three steps, the first (cost per volume) done;
  see "Placement per volume" below. A node whose fill isn't known (no
  volume with a capacity, as in the in-memory node tests that set none)
  costs 1, so `copies` acts as a count there. Not built: estimating `q` from losses (Beta prior
  `(lost+1)/(seen+10)` over the `TTL` window, `copy-loss` then fixing it
  till removed, a reset); the user doubts it's worth it, losses being
  rare and catastrophic. Local value `ℓ` (built 2026-11-28) is one
  `uses` table in the catalog's database, not one per store (the user
  worried about many coupled tables): a fading count per leaf, `ttl` its
  life, so it's in uses per `ttl` and a copy's worth `+ ℓ` against cost
  with no rate to set. Counted in `impl Fetch for Catalog` only, which
  the mesh's serving and audits go round (`get_block`/`read_block`);
  Amino serving isn't a use, by the user's choice for now. A row goes
  with the leaf's last copy (`forget_links`), never kept to remember
  popularity: the user's call, as a block moved off can't have been that
  popular for the space. The same count, with `served` added (the same units),
  orders what trim looks at first (the user's choice, 2026-11-30, over a
  second order by `served`; a random trickle with no order may replace it
  if trim stops walking the DAG); `recent.rs`, an in-memory order by what was served to members
  or Amino, was folded into it (the user prefers fewer moving parts,
  reusing what's there).
- **The public: pull, not push** (the user's principle, 2026-11-28).
  The private mesh pushes (durability is intent: "I never want to lose
  this"); Amino pulls (peers ask). So Amino demand is counted where
  it's served and never shared across the mesh: popular at miny says
  nothing of theseus. It spreads only by pulling (phase two's relayed
  wants). No term for a block's scarcity on Amino, and no asking who
  provides it: network health is a civic duty, any one block's isn't
  (the categorical imperative: if it's worth keeping, someone keeps it),
  save what the user wants for themselves. *Credit* (the user's word, as
  *value* is for copies) is what a peer's worth when it asks, a Beta
  posterior in bytes given against taken (`net/credit.rs`), whose prior
  is `cooperative`. What's served is `served` in `uses`, by credit,
  apart from `ℓ`. `cooperative` (the user's name; "neighborly" was
  internal jargon) is to be the share of `capacity` (once `target`)
  given to the public, taken out of it, not on top (built 2026-11-29,
  as the wiki's "Cooperation" says): the node's own copies cost
  `(S − P)/(C − S)`, which is the `Fill` of `S − P` against `C − P`, so
  members' offers needed no new field; the public's `P/(B − P)`. A
  *lease* (the user's idea) holds what's asked for from collection: set
  to `now + credit × ttl` if later, never added to, so a burst or a
  crowd of made-up peers buys no more than one ask. It and trim's
  `public` mark are columns in `uses`, not `holdings`, which is also
  what an account may read. Credit's prior is `cooperative`, read from
  the config by Amino itself. Capacity is to be per volume, with
  placement.
  Pinned for its own debate: placement units (rendezvous on what a
  block was placed as part of). `ttl` (built 2026-11-28) is how long
  a sighting's believed, so how long a member may be away: intent about
  one's machines, hence config. The audit trickle's pace (8 samples a
  life) and collection's grace follow it. The watermarks
  (`low-water`, `high-water`) are gone; the keys still parse, with a
  warning, since the config denies unknown keys.

- **IPLD**: one canonical data model that codecs round-trip through;
  codecs hand-rolled on the serde harness in `src/serde/`, checked against
  `ipld/codec-fixtures`. `src/ipld.rs` is an abandoned experiment: don't
  build on it. The ecosystem's `ipld-core`/`serde_ipld_*` are dev-only
  oracles (they bring a different `Multihash`).
- **Stores**: multihashes interned per database, ids never crossing
  databases; the multihash is the interchange. It's enough that *an*
  index can be rebuilt. Equivalence across hash functions goes through
  `Same` claims. Parse, don't verify. The offset store never scans for
  offsets.
- **Whole-file CIDs** (kept files, `Same` claims) bridge DASL/ATproto
  blobs to UnixFS, so a whole-file CID can be fetched as blocks verified
  one at a time rather than from a central blob server.
- **SQLite and unions**: a `UNION ALL` view joined to anything (a
  recursive walk's `JOIN up ON a.value = up.id`) is worked out whole,
  then looked in through a throwaway index: the history views took 74 ms
  a walk whatever its size, which kept the daemon at 100% CPU through
  trims (found 2026-11-29). So each history view has halves of its own
  (`anchor_history_sets`, `_views`), and walks join each
  (`up_by_history`). A constant (`a.value = ?1`) is pushed in fine.
  Check a new walk with `EXPLAIN QUERY PLAN` on a copy of the real repo
  for `AUTOMATIC` indexes or a `SCAN` of a big table. The daemon still
  peaks at 100% now and then after that; the user would rather the
  trickles (trim, collection, audits) came to dynamics that don't walk
  the DAG per block at all, later.
- **Transactions** need only be as big as keeps states valid; batch for
  performance, not by reflex.
- **History is a reference**: *live* history, an anchor's past while the
  anchor's still kept, is let go of only explicitly (`hk anchor forget
  --before`). What's ruled out is dropping sets older than some fixed
  time by itself: a causal hash chain keeps the whole history live. An
  anchor nothing keeps any more may have its history collected with it
  (the user's refinement, 2026-11-30).
- **The mesh**: libp2p with a private network key and a daemon owning
  the network; the CLI opens SQLite directly and asks the daemon over a
  Unix socket. Need-driven exchange (adverts of under-replicated blocks,
  wants), sightings apart from blocks, rendezvous hashing to pick who
  holds what. Collection: a keep is only added by a node holding all it
  keeps; condemned, every member asked, collected after a grace period.
- **Users and devices**: a root key certifies device keys; no "root
  machine" (the root is sealed with a passphrase, carried in the mesh
  and in invites). No user until a mesh. Private (one user's trusted
  nodes), protected (friends, separate meshes) and public (Amino) are
  separate regimes. Blocks aren't readable across accounts by CID.
- **Mesh relays**: circuit relay v2 and DCUtR over TCP (the private
  network rules out QUIC); a member with `relay = true` relays, others
  reserve on it. The relay is a full member for now, so it holds blocks
  like any other: with `copies = 2` over three machines, miny holds
  everything. A relay-only node holding nothing is a later option.
- **What's public** (the user's rules):
  - Everything's private by default. A `public` claim makes its roots,
    and everything they link to, public: in `serve` mode given to anyone
    who asks by CID, in `announce` mode also provided on the DHT. Only
    roots are announced, as Kubo's `roots` strategy.
  - What's fetched from Amino is served back by default but **never
    announced**: indexers keep provider records long after they lapse.
    `--private` keeps a fetch to oneself.
  - A private block gets exactly the answer a missing one does, with the
    same timing.
  - Whether a block's public is looked up in stored tables, never by
    walking up through parents per request.
  - Bitswap holds nothing for anyone; its ledger is only for fairness.
  - Phase two, experimental, to be designed in the wiki first: relaying
    others' wants (which hides one's own among them), gated by the
    ledger, a cache quota and a denylist (badbits, IPIP-383), announcing
    relayed fetches only after 24 h ± jitter. The long-term aim is users
    of content indirectly funding its hosting.

## Races to watch for in the mesh

Grants travel on their own protocol, so anything a machine receives may
come before the grants that make sense of it. Judging it against the
grants as they are, once, and never again, loses it: a member told of a
user it hosted before the grants recognized them took it to host no one,
and a guest noticed of shared claims before its grants arrived wanted
nothing and was never noticed again (both fixed 2026-11-27, found as the
`shared` scenario's flakiness). When something's judged by grants, keep
what was said and judge it again when they change, or have the other
side say "can't tell yet" (`unplaced`) rather than "nothing".

Members dial from the port they listen on, so two dialling each other
at once make one TCP connection (simultaneous open) where both are the
noise initiator, and both handshakes fail with "input error". That made
the `copies` scenario fail a third of the time, its fetch landing in
the 2 s before the redial (fixed 2026-11-28: a failed dial from the
listening port is made again at once from a fresh port, and a fetch
with no one to ask waits on pending connections). Two wrong guesses
came first; the cause showed only once dials and their failures were
logged.

## Amino, as learned against Kubo and the real network

- **Kubo sends each Bitswap reply on a stream of its own** and never
  resends one lost. libp2p-stream hands inbound streams over a channel
  with no room and resets the overflow, so Amino takes Bitswap streams
  with its own behaviour (`src/net/amino/inbound.rs`).
- **Kubo wants only of peers it's had blocks from**, LAN peers, peered
  peers and a few at random (`Internal.Bitswap.BroadcastControl`). So
  what hk only serves reaches a Kubo that peers hk.
- **Kubo keeps about 1024 wants per peer**, so fetching is windowed: 256
  wanted at once, each of one source, moved to the next after 3 s or a
  DONT_HAVE. Connected peers are only asked whether they have some.
- **Kubo's WAN DHT ignores peers with only private addresses**, and its
  LAN DHT is another protocol (`/ipfs/lan/kad/1.0.0`): tests use
  11–13.0.0.0/24, not private ranges.
- **The bootstrap peers have RSA keys** (the `rsa` feature).
- **Being seen at the port you listen on proves nothing**: hk dials out
  from it, and a firewall or NAT lets the answers back in. Reachability
  is AutoNAT's dial-back.
- **A DAG's roots are provided by many who hold little under them**:
  whoever visited a site's front page. So a stalled fetch seeks
  providers of a block it's waiting on, in the DHT and of a delegated
  router (`delegated-ipfs.dev`, Routing V1), which knows far more
  providers than the DHT. The router learns what's sought, so it's asked
  only when a fetch stalls.
- **Many providers are HTTP-only trustless gateways**, or reachable only
  through relays or over QUIC. A site that wouldn't fetch at all came at
  400 KB/s once gateways were used.
- **Relays carry almost nothing**: a Kubo relay cuts a circuit after
  2 min or 128 KiB, and Kubo serves no Bitswap over a relayed
  connection. Data flows once DCUtR has punched through, which mostly
  takes QUIC; TCP simultaneous open between rust-libp2p and Kubo fails.
- **rust-libp2p's Kademlia drops a provide whose query times out**, with
  no record put anywhere; Amino provides it again at the next look.
  Queries stall on closest peers that can't be dialled.
- **Podman quirks** for tests: its networks route to each other through
  the host, so a "NAT" network can still be dialled into from another
  podman network (kubo.sh keeps the fetcher out with
  `Swarm.AddrFilters`); `--internal` cuts a network off entirely. The
  test image has no `ip`; use `hostname -I`.

## Where things stand (2026-11-27)

Amino phase one is done: serving and announcing public claims, fetching
as sessions, AutoNAT, delegated routing, HTTP gateways, QUIC, the relay
client with DCUtR, and relay reservations behind a NAT. Not done:
phase two (relaying wants); a fetch outliving the command that started
it, which the user may want cancelled with the command; `hk block get`
falling back to Amino as `cat` and `get` do; a "hold no copies" setting
for a relay like miny. (`strip = true` is in the release profile since
2026-12-01: 39 MB down to 28 MB.)

## Placement per volume (step 1 built 2026-11-30)

Step 1 of the wiki's "Bits and access" is built (`src/store/room.rs`),
all local, nothing new on the wire:

- **Capacities are stated, never guessed**: `[volume.<name>] capacity`,
  `default` for the repo's own volumes (db and shards; see below).
  A volume without one takes no copies, with a warning; `hk node run`
  refuses to start with none loaded. The user chose (2026-11-30) that
  this holds for the repo's own volumes too, so every machine needs a
  `capacity` now, and the mesh tests pass `--capacity 100G` unless a
  scenario says one. The old fill of stored + free (for a node with no
  capacity) is gone.
- **The catalog owns it**, not the node: `Catalog::open_repo` loads the
  capacities from the config (`Capacities::of`), so `hk add`
  places leaves the same way as the daemon; the daemon loads again with
  `--capacity` over it (`daemon::Balance`). What's stored per
  filesystem is measured by SQL at most once a minute and counted as
  it's placed or let go of in between; `trim::Space` is gone.
- **Fill per filesystem** (same `st_dev`), capacities summed. In-memory
  volumes (tests) are on no device, so each is a filesystem of its own.
- **New raw leaves** go on the cheapest filesystem with room, after the
  offset store (a range of a file kept in place costs nothing); with
  nothing loaded or no room, the old fixed order. Structure stays in
  the main database.
- **Trim** weighs each copy against its own filesystem's cost
  (`copy_cost`); a copy on an own volume that isn't loaded costs
  infinity, so it moves off. A copy that goes but is worth its space on
  another loaded filesystem is moved there (`cheaper_for`, `move_to`)
  before handing off; never beside a staying copy on the same device or
  `disk:` risk. Loaded volumes count as own (droppable, collectable).
- **The offer** is the cheapest filesystem's room and fill.

Then (2026-11-30, the user's call: "no exceptions is the most honest, so
there can't really be a main volume"):

- **A capacity can be a share** of the room on the volume's filesystem,
  `"50%"`, the room being what's kept there plus what's free, measured
  with the rest once a minute. Each byte kept is one less free, so it
  doesn't chase its own writes; it shrinks as other programs fill the
  disk. `"100%"` is the old stored + free. Shares on one filesystem add,
  at most 100%. A live `df` for an unset capacity was offered and turned
  down: it fills the disk till free is about a tenth of what's kept, and
  is a guess again.
- **The repo's database and shards are one volume, `[volume.default]`**,
  made with the repo but otherwise like any other. `[node] capacity` and
  `target` are still read as it, with a warning; `--capacity` says over
  it. `[volume.db]`, `[volume.shards]` and `hk volume add default` are
  refused.
- **A repo with no `config.toml` is given one** on opening
  (`config::DEFAULT_FILE`, `"50%"`), if the directory's this account's;
  a file there is never rewritten, so ender's still needs the line.
- **Pending, the user's model** (2026-11-30, refined in discussion):
  - **Forms aren't indexes.** Table forms (UnixFS nodes as rows, dag-cbor
    as JSONB, claims as rows) came from Nayuki's point that tables hold
    well-known blocks more compactly than raw bytes: compression by
    schema, open to any block of a shared shape. That they can be
    queried is a side effect. Volumes need no index of their own.
  - **The catalog is the one index**, rebuildable from the volumes,
    on a disk that can fail like any other, often the one a volume's
    on. Where a form's tables sit in the catalog's own database (the
    default volume), the catalog can use them rather than keep the same
    again. Elsewhere it needs what its queries need: links (`refs`), the
    claim index (tags, keeps, heads, grants) apart from claim rows, and
    whatever `file_root`, `rehome` and the mount-point scan read of
    `unixfs_*` (those read `blocks.db` only now).
  - **Claims are collected** (built 2026-11-30; the wiki's "Collecting
    claims"): a claim goes once it's retracted by a tomb that counts, or
    everything it's about is gone (not held, not referenced, not
    leased), the user's first design ("never collected" came in later).
    An identity target (an anchor) is gone once unreferenced, so sets go
    with their anchor once nothing keeps it. Tombs and signatures go once
    what they target has; `device`, `name` and `grant` never, nor their
    tombs. A member answers `condemn` for a claim by these rules, so it
    keeps a tomb while it holds what the tomb retracts. Claims about what
    goes, and about an anchor a gone block linked to, are judged in the
    cascade; the trickle samples claims (`claim_sample`) as dissolved ones
    are in no volume. A dry run on a copy of ender's catalog found 3 of
    about 27,000 collectable: two sets of an unreferenced anchor, and a
    keep that never counted. Not handled: a member lacking a tomb can't
    say it holds what the tomb retracts. More copies of claims for
    recovering the index come from step 2's `k_volume`, not a rule.
    Structure stays in the catalog: its index would be most of it again
    (decided with the user, 2026-11-30).
  - **A superblock** on each volume, the user's idea: keys (sealed) and
    what's needed to bring the node back from that volume alone. The
    user's further idea: a key per superblock, signed by the node's key
    for provenance, one chosen if the node's key is lost and the rest
    re-signed under it. Against that: only the root's `device` claims
    make a key count, so a key the node signs counts for nothing without
    a new delegation; and the sealed root alone already restores a node
    (a fresh key, certified, the old tombed). Volume keys earn their
    place if a volume ever signs for itself, as a shared one saying who
    wrote what.
  - Structure never moves once placed (trim drops only leaves). To be
    planned with the user before building.

Step 2 built (2026-11-30): `balance::Counts` (volumes, nodes), a copy
worth *half* what it adds to each, the user's choice over the wiki's
plain sum, so one disk a machine behaves exactly as before and `copies`
keeps its meaning. `durability::counts` replaces `holders`. An audit that
finds no member a copy's worth its space to settles for one here
(`settle_here`: `second_for`, `copy_onto`, never on a filesystem or disk
holding one); trim's `thin` lets a second copy here go alone once it's
worth less than its filesystem's cost, asking no one. Trim's start used
to fold sightings into this node's own holding, counting them as one
copy; they're per member now. `hk volume replicate` is gone (the user's
choice), and with it dissolved claims copied to every database volume;
`hk volume copy` stays. The shared-volume mesh scenario
(`shared_volume`, two machines mounting one Podman volume) found that
step 1's "loaded volumes count as own" let a trim on one machine delete
the other's copy on the volume they share: now a volume another member's
been sighted holding copies on isn't droppable (`droppable_volumes`),
and trim skips a copy on a label a member's grant names. Checked by
mutation: without it the scenario fails. Found there, not fixed: a keep
doesn't reach a member that holds its target only on a shared volume,
so that member's account can't read it (claims go to members that ask).
Step 3 built (2026-11-30): `q_node` measured (`net/presence.rs`), not
from sightings after all but from connections: per member of the mesh,
time watched and time away from here, both fading over the `ttl`, a
`presence` table keyed by mesh (meshes share the catalog's database).
`q_node` is away over watched, summed, with `copy-loss` as a prior worth
*one* member-`ttl`: the fading caps each member's data at one `ttl`, so
the wiki's prior of 10 would never be outweighed. A gap over 5 minutes
between looks (node off) counts for no one. Looked at each trickle tick.
`Worth` and `Scales` carry `q_node`; `Worth::even` for tests. Clients
don't count.

The keep that never reached a member holding its target only on a shared
volume (fixed 2026-12-01) wasn't about wanting, as first guessed: the
notices protocol (`net/structure.rs`, the backreference push) already
wants by the index, which knows the volume's blocks. Two things stopped
it. A full node refused the whole push (`answer_push`'s room check), so
claims now need no room (`Push::room_needed`), per the user's best-effort
backreference principle. And alpha's audits had put the keep's signature
on the shared volume, so beta held it as flatfs bytes, took itself to
have it, and never asked, while its claim index lacked it: catch-up now
reads new blocks of at most 64 KiB and indexes claims among them
(`index_found_claim`), and a claim put that's already held elsewhere goes
into the claim index (`index_claim`). Each half checked by mutation.

Structure off the default volume (built 2026-12-01, the user's call:
"primarily stored with the catalog but *replicated* to other volumes when
there is insufficient space among other nodes"). Structure is never moved:
the catalog's copy is its index (`drop_on` refuses it). Audits already
settled for a copy here (`settle_here`); trim now thins such extra copies
(`thin_structure`, `thin_except`). Claims go with what they're about
(`carry_claims`, on `copy_onto` and `move_to`, over `claims_following`
with `keys = true` so signers' certificates go too): dissolved ones as
flatfs files named by their identity CIDs (`copy_dissolved`), read back by
catch-up and `reindex` and never recorded as placements. Thinning asks no
one, so it raced the sighting guard on shared volumes (the full suite
caught it once; the scenario now trims before any sighting): a volume where
catch-up finds blocks this node didn't put is marked `shared` (a column on
`volumes`, SCHEMA 13, fixture `2026-12-01-shared-volumes`) and never
droppable. A volume carried over from another machine, or attached by a
restored node, counts as shared too: it costs room, never data. Nothing yet
unmarks one.

Superblocks (built 2026-12-01, the user chose the sealed node key):
`src/superblock.rs`, per node in `.superblocks/<peer ID>` (flatfs skips
dot-directories now) or `<file>.superblocks`. Sealing takes the
passphrase, which the daemon never has, so `hk volume add` writes one
when it's at hand and `hk volume seal` otherwise. `hk volume restore`
makes a fresh node certified by the root (the user's choice, so two
restores can't be one node), or `--same-node` with the swarm key and
members. Not done: refreshing superblocks when the config or members
change (only on `seal`), and restoring the other volumes it names.
