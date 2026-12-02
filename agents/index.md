# Agent memory

What sessions working on holokeep carry from one to the next. Every
session loads `character.md` (who you are), this index, and `AGENTS.md`
(the rules for working here). Read the rest when it's relevant.

## How it's kept

There are four kinds of note, one directory each, one note per file:

- **Decisions** (`decisions/`): what was chosen, why, and what it
  replaced. A decision is never edited away: a new one says `supersedes`,
  and the old one's `status` becomes `superseded`. `proposed` marks one
  still under debate.
- **Lessons** (`lessons/`): what went wrong, how it showed, and the rule
  it gave. Like a proptest regression, every lesson names its `guard`:
  the test, scenario or rule that catches the failure now. A lesson with
  no guard is only an observation; say so in its `guard`.
- **Episodes** (`episodes/`): one per session, written at its end: what
  was done, what surprised, what's left open, and the session's
  transcript ID. Decisions and lessons distilled from an episode say so
  in `from`.
- **State** (`state.md`): where things stand now. Replaced as things
  change.

Each file starts with front matter: `kind`, `date`, `status`, `links`
(other notes by file name), and `guard` for lessons, `from` where a note
came from an episode. In the text, `[[name]]` links another note. The
front matter is a draft of the dag-cbor structure these notes may become.

`character.md` is the user's. Change it only with their say. Add a line
here for each new note.

## Decisions

- [homeostasis-over-hyperparameters](decisions/homeostasis-over-hyperparameters.md): forces that balance over knobs; config states intent
- [fewer-moving-parts](decisions/fewer-moving-parts.md): extend what's there; offer the merge when two things overlap
- [write-for-first-pass-comprehension](decisions/write-for-first-pass-comprehension.md): explicit, terms before shorthand, not compressed
- [no-silent-privilege](decisions/no-silent-privilege.md): no standing root without the user's say; `sudo -n true` is fine
- [copies-are-a-balance](decisions/copies-are-a-balance.md): a copy's worth `q^(k−n)` against space's cost `p/(1−p)`
- [local-value-and-uses](decisions/local-value-and-uses.md): one fading `uses` count per leaf, also trim's order
- [public-pull-not-push](decisions/public-pull-not-push.md): the mesh pushes, Amino pulls; credit, `cooperative`, leases
- [ttl-is-intent](decisions/ttl-is-intent.md): how long a member may be away; watermarks gone
- [ipld-canonical-model](decisions/ipld-canonical-model.md): one data model, hand-rolled codecs; `src/ipld.rs` abandoned
- [stores-intern-per-database](decisions/stores-intern-per-database.md): ids never cross databases; parse, don't verify
- [whole-file-cids](decisions/whole-file-cids.md): `Same` claims bridge whole-file CIDs to blocks verified one at a time
- [transaction-size](decisions/transaction-size.md): only as big as keeps states valid
- [history-is-a-reference](decisions/history-is-a-reference.md): live history goes only explicitly
- [mesh-need-driven-exchange](decisions/mesh-need-driven-exchange.md): pnet + daemon, adverts, wants, pushes, rendezvous
- [collection](decisions/collection.md): the holding rule, condemn and ask every member, grace
- [anchors](decisions/anchors.md): empty identities with claims hung on them
- [users-and-devices](decisions/users-and-devices.md): a sealed root certifies devices; three regimes
- [mesh-relays](decisions/mesh-relays.md): circuit relay v2 and DCUtR over TCP; the relay is a full member
- [what-is-public](decisions/what-is-public.md): public claims, fetched never announced, private as missing
- [amino-phase-two](decisions/amino-phase-two.md): proposed: relaying others' wants
- [capacities-are-stated](decisions/capacities-are-stated.md): every volume states one, shares allowed, no main volume
- [forms-arent-indexes](decisions/forms-arent-indexes.md): tables are compression by schema; the catalog is the one index
- [claims-are-collected](decisions/claims-are-collected.md): retracted or about nothing left
- [structure-stays-with-the-catalog](decisions/structure-stays-with-the-catalog.md): copied elsewhere when needed, never moved; claims travel along
- [bits-and-access](decisions/bits-and-access.md): `k_volume` and `k_node`, each worth half; placement per volume
- [q-node-measured](decisions/q-node-measured.md): from connections, prior worth one member-`ttl`
- [shared-volumes-marked](decisions/shared-volumes-marked.md): blocks found that this node didn't put mark a volume never droppable
- [superblocks](decisions/superblocks.md): sealed node key, root, config per node per volume; restore
- [placement-units](decisions/placement-units.md): proposed: rendezvous on what a block was placed as part of

## Lessons

- [grants-arrive-late](lessons/grants-arrive-late.md): judge again when grants change, or say "can't tell yet"
- [members-dialling-at-once](lessons/members-dialling-at-once.md): simultaneous open broke both handshakes; log before guessing
- [a-keep-that-never-arrived](lessons/a-keep-that-never-arrived.md): a confident wrong diagnosis; two real causes
- [thinning-raced-sightings](lessons/thinning-raced-sightings.md): make the test hit the race every time before trusting the fix
- [trim-took-a-shared-volumes-copy](lessons/trim-took-a-shared-volumes-copy.md): loaded volumes aren't all one's own
- [superblocks-collided](lessons/superblocks-collided.md): files on a volume may be written by another machine
- [tolerance-made-copies-worthless](lessons/tolerance-made-copies-worthless.md): shared risks said every extra copy was worth 0
- [old-versions-condemned](lessons/old-versions-condemned.md): collection took 73 of 82 values
- [union-views-worked-out-whole](lessons/union-views-worked-out-whole.md): SQLite views joined to walks; check with EXPLAIN QUERY PLAN
- [a-grep-committed-a-red-run](lessons/a-grep-committed-a-red-run.md): gate on exit codes
- [a-trailing-echo-hid-a-failure](lessons/a-trailing-echo-hid-a-failure.md): run the mesh suite bare
- [a-delete-chose-39-not-13](lessons/a-delete-chose-39-not-13.md): never delete in the same command as the selection
- [rm-on-a-variable-path](lessons/rm-on-a-variable-path.md): the variable could be empty
- [cargo-fmt-rewrote-everything](lessons/cargo-fmt-rewrote-everything.md): never run it here
- [a-new-build-against-the-old-daemon](lessons/a-new-build-against-the-old-daemon.md): restart the daemon and mount after installing
- [wiki-snapshot-lag](lessons/wiki-snapshot-lag.md): check docs/wiki has the new text
- [kubo-replies-on-streams-of-their-own](lessons/kubo-replies-on-streams-of-their-own.md): Amino takes Bitswap streams itself
- [kubo-wants-of-few-peers](lessons/kubo-wants-of-few-peers.md): Kubo asks few peers, keeps ~1024 wants; fetches are windowed
- [kubo-dht-ignores-private-addresses](lessons/kubo-dht-ignores-private-addresses.md): tests use public-looking ranges
- [seen-at-a-port-proves-nothing](lessons/seen-at-a-port-proves-nothing.md): reachability is AutoNAT's dial-back
- [roots-are-provided-by-many](lessons/roots-are-provided-by-many.md): seek providers of the stalled block; use gateways
- [relays-carry-almost-nothing](lessons/relays-carry-almost-nothing.md): Kubo relays punch through, they don't carry
- [kademlia-drops-a-timed-out-provide](lessons/kademlia-drops-a-timed-out-provide.md): provide again at the next look
- [podman-networks-route-through-the-host](lessons/podman-networks-route-through-the-host.md): filter addresses in tests

## Episodes

- [2026-12-01-structure-and-superblocks](episodes/2026-12-01-structure-and-superblocks.md): placement per volume, structure copies, superblocks, this directory

## State

- [state](state.md): what's done and what isn't
