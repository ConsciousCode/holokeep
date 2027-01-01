# Agent memory: the index

`agents/` has three parts:

- `agents/harness/`: Claude Code's auto-memory. Notes there can be
  recalled automatically, and its `MEMORY.md` is loaded every session.
  Only what must always be recallable goes there; its `MEMORY.md` says
  what that is.
- `agents/memory/`: everything else that's been decided or learned,
  reached through this index and through links.
- `agents/primary/`: the raw record. Episodes, one per session, and
  compaction summaries (`primary/private/summaries/`, git-ignored, as
  they quote the user), saved by a hook.

`agents/character.md` is who you are; it's the user's, so change it only
with their say.

## Kinds of note

- **Decisions**: what was chosen, why, and what it replaced. A decision
  is never edited away: a new one says `supersedes`, and the old one's
  `status` becomes `superseded`. `proposed` marks one still under debate.
- **Lessons**: what went wrong, how it showed, and the rule it gave. Like
  a proptest regression, every lesson names its `guard`: the test,
  scenario or rule that catches the failure now. A lesson with no guard
  is only an observation; say so in its `guard`.
- **Episodes**: one per session, written at its end: what was done, what
  surprised, what's left open, and the session's ID. Decisions and
  lessons distilled from an episode say so in `from`.
- **State** (`harness/state.md`): where things stand now, replaced as
  things change.

Each file starts with front matter. `name`, `description`, `modified`
and `metadata.type` are for the harness (`description` is what recall
reads, so make it say what the note is about in a sentence). `kind`,
`date`, `status`, `links` (other notes by name), `guard` and `from` are
ours. In the text, `[[name]]` links another note wherever it lives. The
front matter is a draft of the dag-cbor structure these notes may
become. Add a line to the right index for each new note.

## Decisions

- [finding-without-hierarchy](decisions/finding-without-hierarchy.md): cp links by CID, name@@ versions, tag queries , + -, collections as folders of whatever is tagged collections, names per listing, ext: tags at import, explicit derived views
- [said-of-contents-and-carried](decisions/said-of-contents-and-carried.md): `attr` claims under xattr names, on contents, copied to what's saved over them; no anchor per edited file; `note` as claims with a SQL cache; when IPLD beats a file; view is not derive
- [keys-shown-by-name](decisions/keys-shown-by-name.md): listings show key names, `<login>@<host>` for account keys; access still by peer ID
- [cids-shown-by-their-end](decisions/cids-shown-by-their-end.md): listings show the last 12 characters, taken back by any command; never stored or sent
- [where-else-is-name-at-equals](decisions/where-else-is-name-at-equals.md): `name@=/` links to every place a block is, flat with ~marks; short CIDs link to full ones in the mount; index of ends deferred (its `@=` part superseded)
- [recall-is-pushed](decisions/recall-is-pushed.md): related things brought up unasked; a trial of words against six embedding models; words first (proposed for the soup; tried on these notes by a hook)
- [new-files-are-read-later](decisions/new-files-are-read-later.md): a new file is noted and read in the background, for its type and words; the index is settled, not queued
- [derive-is-of-what-it-was](decisions/derive-is-of-what-it-was.md): what was made from what, not carried over an edit, so it can be told as stale; keeps and runs nothing
- [a-derive-is-signed-of-one-file-read](decisions/a-derive-is-signed-of-one-file-read.md): `hk derive run` watches a command through the mount, and signs only where what wrote a file read one
- [ideas-are-versioned](decisions/ideas-are-versioned.md): `IDEAS.md` is committed since 2026-12-20, so stale ideas go with their history kept
- [chunkers-first](decisions/chunkers-first.md): WASM importing began as chunkers, `hk add -s tar|zip|fastcdc`; extractors and outside sources wait
- [extractors-at-import-and-by-hand](decisions/extractors-at-import-and-by-hand.md): extractors run by `extract=` rules at import and by `hk extract` over what `find` picks; `hk.<table>.<name>` attributes
- [no-rules-built-in](decisions/no-rules-built-in.md): no rule is built in since 0.18.7; a new soup's first commit writes them into its root `.souprules`, heeded as if there till then
- [jobs-wasm-first-llm-as-host](decisions/jobs-wasm-first-llm-as-host.md): jobs run WASM first, shaped by ACTs (triggered, long-lived, pure, calling a model); a model is a host function treated as pure
- [hk-ask-answers-are-kept](decisions/hk-ask-answers-are-kept.md): hk.ask keeps the first answer at any temperature, keyed by the request CID over linked messages, nonce to ask again; answers are originals, lowest CID wins; model is a role per node; endpoint in node config
- [asks-are-forwarded-not-jobs](decisions/asks-are-forwarded-not-jobs.md): a job with no model for its role here forwards the ask to the user's other machines in rendezvous order, instead of moving the job; roles never announced
- [job-tags-are-unreviewed-till-looked-over](decisions/job-tags-are-unreviewed-till-looked-over.md): what an --each job makes of a file is said as attributes `hk.<job>.*` and tags, a model's tags mixed with the user's plus `unreviewed` till taken away; entries wait for memoria
- [pam-waits-for-a-reason](decisions/pam-waits-for-a-reason.md): PAM sessions for `hk shell` put off, as no node runs as root and the reason (Ezra as a proper user) waits on memoria-like memory; the design for when it comes
- [a-drive-volume-is-flatfs-through-rclone-first](decisions/a-drive-volume-is-flatfs-through-rclone-first.md): Google Drive as a shared flatfs volume through rclone, no owners; on a fresh volume most of a block's 1.2 s was making its shard folder on Drive (once per shard), then 0.29 s a block, mostly a lookup of the shard's listing; 8 at once, each written in its shard, 100 MB in 13 s (0.22.16)
- [standing-jobs-are-open-terms](decisions/standing-jobs-are-open-terms.md): standing jobs, the first trigger: anchors read now make a job, had or run, `out` set; a machine's own; results kept only through anchors
- [standing-jobs-stand-in-the-soup](decisions/standing-jobs-stand-in-the-soup.md): standing jobs as `jobs/<name>.job` files, run by the pinned machine online, else the holder of the file ranking first by rendezvous
- [pins-are-keeps-on-machines](decisions/pins-are-keeps-on-machines.md): pins, keeps naming devices by machine name; the device fetches and never trims them, refusing newer pins over its capacity; before jobs are placed by them
- [wasm-compiled-once](decisions/wasm-compiled-once.md): WASM from the soup compiled once, cached by CID, engine and CPU; only what this machine compiled is loaded (views do so since 0.18.1)
- [views-start-with-unixfs](decisions/views-start-with-unixfs.md): the first view is UnixFS over dag-pb, since it spans blocks; then `View` blocks, the mount, a zip, WASM
- [views-are-asked-for-by-name](decisions/views-are-asked-for-by-name.md): `name@zip/` opens, `name@/` only suggests; `hk view` links one
- [built-in-views-are-late-bound](decisions/built-in-views-are-late-bound.md): `hk view` is a symlink, `/cid/<cid>@zip`; built-in views by name, WASM ones by CID
- [Few views built in](decisions/few-views-built-in.md) — zip, tar and gzip; any more as WASM
- [WASM interpreted first](decisions/wasm-interpreted-first.md) — wasmi, and what it, wasmtime and Pulley measured; compiling grafted on later
- [How WASM views are called](decisions/wasm-view-interface.md) — stopped to be given bytes, memory copied to go back, 9P's verbs without its sessions
- [Linked views are opaque to IPLD](decisions/linked-views-are-opaque-to-ipld.md) — links as text in a symlink; what would make UnixFSv2 worth designing
- [Commits fade](decisions/commits-fade.md) — the wait between commits follows a count that fades, and the writers it was tried on
- [parents-are-name-at-caret](decisions/parents-are-name-at-caret.md): `name@^/` lists the folders a block is in, once each; replaced `@=` in 0.12.11
- [tag-names-percent-encoded](decisions/tag-names-percent-encoded.md): tags/ writes `/` `%` NUL as %2F %25 %00, no substitutes; mime:type/subtype and mime:type/*
- [local-value-and-uses](decisions/local-value-and-uses.md): one fading `uses` count per leaf, also trim's order
- [public-pull-not-push](decisions/public-pull-not-push.md): the mesh pushes, Amino pulls; credit, `cooperative`, leases
- [ttl-is-intent](decisions/ttl-is-intent.md): how long a member may be away; watermarks gone
- [paths-everywhere](decisions/paths-everywhere.md): CID or soup path (`./` forces a path), lexical `..`, `.@@`, tags as `user.xdg.tags`, an anchor's at its top
- [whole-file-cids](decisions/whole-file-cids.md): `Same` claims bridge whole-file CIDs to blocks verified one at a time
- [mesh-need-driven-exchange](decisions/mesh-need-driven-exchange.md): pnet + daemon, adverts, wants, pushes, rendezvous
- [collection](decisions/collection.md): the holding rule, condemn and ask every member, grace
- [anchors](decisions/anchors.md): empty identities with claims hung on them
- [mesh-relays](decisions/mesh-relays.md): circuit relay v2 and DCUtR over TCP; the relay is a full member
- [amino-phase-two](decisions/amino-phase-two.md): proposed: relaying others' wants
- [forms-arent-indexes](decisions/forms-arent-indexes.md): tables are compression by schema; the catalog is the one index
- [claims-are-collected](decisions/claims-are-collected.md): retracted or about nothing left
- [bits-and-access](decisions/bits-and-access.md): `k_volume` and `k_node`, each worth half; placement per volume
- [q-node-measured](decisions/q-node-measured.md): from connections, prior worth one member-`ttl`
- [shared-volumes-marked](decisions/shared-volumes-marked.md): blocks found that this node didn't put mark a volume never droppable
- [superblocks](decisions/superblocks.md): sealed node key, root, config per node per volume; restore
- [placement-units](decisions/placement-units.md): proposed: rendezvous on what a block was placed as part of
- [balance-by-local-events](decisions/balance-by-local-events.md): accepted: audits and trims by local events, one trickle over one walk
- [anchors-are-the-keeps](decisions/anchors-are-the-keeps.md): accepted, all done: anchors held till tombed beside keeps, what each holder holds kept as rows, copies by the nearest keep through holders
- [users-map-to-local-uids](decisions/users-map-to-local-uids.md): accepted, done: a mesh user is its account here or a `[[user]]` entry, else nobody; ambiguity and unsaid root are nobody; no shell as nobody
- [shell-served-by-the-node](decisions/shell-served-by-the-node.md): accepted, done: the shell is a service the node serves itself; whoever may write its anchor, as their mapped uid, never nobody
- [machine-anchors](decisions/machine-anchors.md): accepted, done: a machine's anchor derived from its key names its shell; `machines/` is a mount view, not protocol; `hk shell <name>`
- [serve-grants-by-root](decisions/serve-grants-by-root.md): accepted, done: a shell needs `/serve/shell` given to the device by the user's root key alone; closed until given
- [root-rotation-by-pre-rotation](decisions/root-rotation-by-pre-rotation.md): accepted, partly superseded by user-named-by-inception; commitment built, rotation not: KERI pre-rotation, next key under a recovery code; old signatures count to a cutoff
- [user-named-by-inception](decisions/user-named-by-inception.md): accepted, built in 0.5.0: a user named by their first event's hash; root keys stand for their user, so naming moves nothing; no witnesses; next key committed by hidden name
- [bootstrap-peers-to-join-only](decisions/bootstrap-peers-to-join-only.md): Amino joins by kept peers, bootstrap peers only while too few, dropped once 20 others; hashed (RSA/ECDSA) peers never kept
- [hard-links-are-second-names](decisions/hard-links-are-second-names.md): accepted, built in 0.5.1: a hard link is a second name for what a file is now, by block or copy, writes not shared; moves between anchors are renames (0.5.3)
- [links-name-blocks-or-anchors](decisions/links-name-blocks-or-anchors.md): accepted, built in 0.23.2: `hk fs ln` links directories and cid/ too; anchors by mount point, else by block; `--anchor` makes a folder one first
- [bittorrent-bridging](decisions/bittorrent-bridging.md): proposed, very low priority: what bridging BitTorrent would run into
- [modes-in-unixfs](decisions/modes-in-unixfs.md): accepted, built in 0.6.0: modes and mtimes kept on each committed file's root in UnixFS, not beside the DAG; owner rw always kept
- [friends-hold-vaults-opaquely](decisions/friends-hold-vaults-opaquely.md): accepted, built in 0.6.1–0.6.2: unkept blocks aren't audited (`hk add --copies`); a friend's vault is opaque blobs its holder never audits; the owner fetches door writes
- [rotation-re-signs-and-duplicity-voids](decisions/rotation-re-signs-and-duplicity-voids.md): accepted, built in 0.7.0: the new root re-signs what the old one signed up to its last sign; every root names the user, only the latest signs; two rotations from one event void each other
- [groups-beyond-the-mesh](decisions/groups-beyond-the-mesh.md): proposed, deferred: groups as histories of grants held by no one key, spanning meshes through sealed anchors whose readers they decide
- [owner-device-split-opt-in](decisions/owner-device-split-opt-in.md): accepted: the owner's own device key, apart from node.key, opt-in for existing repos by a command with the passphrase
- [a-split-machine-is-only-a-machine](decisions/a-split-machine-is-only-a-machine.md): accepted: after `hk device split`, node.key is only a machine, by its /mesh/machine grant; its certificate retracted, its claims re-signed (0.8.0)
- [quic-proves-the-swarm-key](decisions/quic-proves-the-swarm-key.md): QUIC between members, each end proving the swarm key first; a stranger may learn a peer ID; TCP kept near by
- [gone-after-a-ttl](decisions/gone-after-a-ttl.md): the lost scan doesn't wait for a member watched away for a whole `ttl`
- [compare-whats-said](decisions/compare-whats-said.md): members compare which claims stand on what both hold, every `ttl`, and mend what's missing both ways
- [mixed-signs-stay](decisions/mixed-signs-stay.md): signs mixing live claims with collected ones aren't signed again: 28 MB isn't worth weakening `--until`

## Lessons

- [a-keep-that-never-arrived](lessons/a-keep-that-never-arrived.md): a confident wrong diagnosis; two real causes
- [thinning-raced-sightings](lessons/thinning-raced-sightings.md): make the test hit the race every time before trusting the fix
- [a-thread-caught-up-for-everyone](lessons/a-thread-caught-up-for-everyone.md): standing jobs reopened the repo every 2 s, each a look at every Drive shard; it was the node's only catch-up
- [a-mount-that-died-was-written-under](lessons/a-mount-that-died-was-written-under.md): rclone OOM-killed, the node wrote under the empty mount point; a write never makes a volume's own folder
- [a-dial-that-came-too-soon-kept-quic](lessons/a-dial-that-came-too-soon-kept-quic.md): members stayed on QUIC alone, never dialled again; abandoned dials look like disconnects
- [judged-once-at-connect](lessons/judged-once-at-connect.md): a revoked device kept acting for its user; judge again when certificates change, not only grants
- [trim-took-a-shared-volumes-copy](lessons/trim-took-a-shared-volumes-copy.md): loaded volumes aren't all one's own
- [superblocks-collided](lessons/superblocks-collided.md): files on a volume may be written by another machine
- [tolerance-made-copies-worthless](lessons/tolerance-made-copies-worthless.md): shared risks said every extra copy was worth 0
- [old-versions-condemned](lessons/old-versions-condemned.md): collection took 73 of 82 values
- [a-grep-committed-a-red-run](lessons/a-grep-committed-a-red-run.md): gate on exit codes
- [a-trailing-echo-hid-a-failure](lessons/a-trailing-echo-hid-a-failure.md): run the mesh suite bare
- [a-machine-has-two-keys](lessons/a-machine-has-two-keys.md): pins by hostname were held nowhere on split-key machines; mesh two hid it
- [a-node-replaced-under-a-thread](lessons/a-node-replaced-under-a-thread.md): a node replaced on joining a mesh lost what the daemon set on it (the job thread's online set, then its repo); `succeed` carries both
- [grep-q-failed-what-matched](lessons/grep-q-failed-what-matched.md): under pipefail, `| grep -q` fails what it matched
- [a-script-checked-only-by-compiling](lessons/a-script-checked-only-by-compiling.md): a variable with a function's name kept tag-backfill.py from running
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
- [a-new-name-no-member-could-place](lessons/a-new-name-no-member-could-place.md): a renamed user stalled the mesh; rehearse identity changes from the old build
- [scenarios-run-by-name-hid-their-order](lessons/scenarios-run-by-name-hid-their-order.md): run the whole mesh suite when scenario steps change
- [a-premise-one-member-held](lessons/a-premise-one-member-held.md): `lost` flaked as only one member had the copy-loss its premise needed
- [commits-read-every-work-file](lessons/commits-read-every-work-file.md): overlay commits re-hashed every work file, and start-up commits ran in FUSE init, hanging a big mount
- [holders-left-unwalked](lessons/holders-left-unwalked.md): most anchors had no reach after the user was named, so what members sent became unreadable; a daily guard walks them
- [a-question-on-an-unchecked-premise](lessons/a-question-on-an-unchecked-premise.md): asked the user to choose how to keep mode and mtime through the shard/work split, though the mount never showed them
- [wiki-pages-gone-after-a-fold](lessons/wiki-pages-gone-after-a-fold.md): six wiki pages dropped by the first commit after ender restarted on 0.5.9; restored; marks that outlived commits, cleared at each commit since 0.8.1; folding still off
- [a-wait-read-its-answer-once](lessons/a-wait-read-its-answer-once.md): fork_merge's flake, a `$(…)` in a wait's arguments read once; guard `same_content`
- [grant-evidence-compared-with-itself](lessons/grant-evidence-compared-with-itself.md): a certificate arriving with no grant changing was never told to members, before and after read from the same database; guard the mesh scenario `split`
- [a-blob-that-was-its-own-block](lessons/a-blob-that-was-its-own-block.md): rehoming a one-chunk file deleted it, the whole and its one block hashing alike at the same shard path; guards `a_file_of_one_leaf_in_the_shards_is_left_as_it_is`, `ranges_of_kept_files_that_are_gone_are_forgotten`
- [no-answer-isnt-no](lessons/no-answer-isnt-no.md): the lost scan fetched trimmed copies back and took no answer for "doesn't have it", reporting 45 GB lost that theseus held; guards `what_s_lost_is_what_no_member_answers_it_holds`, `a_scan_reports_only_what_no_member_has`, mesh `lost`
- [the-planner-started-at-the-wrong-end](lessons/the-planner-started-at-the-wrong-end.md): is_public and same_as scanned every claim and multihash per Amino want, holding miny at 100% CPU; guard `what_each_want_asks_reads_no_whole_table`
- [kubo-never-hangs-up](lessons/kubo-never-hangs-up.md): Kubo's open Bitswap streams kept Amino's connections from idling, piling to ~1000 till miny ran out of files or memory; guard `past_the_most_it_keeps_the_peers_heard_from_least_lately_are_let_go`
- [a-scan-that-said-nothing](lessons/a-scan-that-said-nothing.md): the lost scan took back none of ~94k false reports: every batch at once, one timeout voiding a member, a member away voiding all, silent; guards `a_scan_asks_a_batch_at_a_time`, `a_scan_reports_only_what_no_member_has`
- [a-busy-start-undid-its-mount](lessons/a-busy-start-undid-its-mount.md): the daemon exited on a busy database while opening its node, killing the mount mid-commit, so each restart undid the last; guard `a_node_starting_waits_out_another_writer`
- [compaction-keeps-less-than-the-tail](lessons/compaction-keeps-less-than-the-tail.md): the latest transcript held more of what was needed after a compaction than its summary; memoria-style recall did worse unless given the latest entries
- [sixteen-statements](lessons/sixteen-statements.md): rusqlite's statement cache held 16 of hk's ~400 statements, so busy paths compiled them afresh; guard `a_connection_keeps_its_statements_prepared`
- [a-one-chunk-file-swapped-for-its-layout](lessons/a-one-chunk-file-swapped-for-its-layout.md): small files on another member read as EIO: fetching swapped the one-chunk leaf for its layout here; guards `a_one_chunk_files_leaf_is_fetched_though_its_layout_is_here`, `a_one_chunk_files_leaf_no_member_has_is_said_missing`
- [a-folder-noticed-for-each-file](lessons/a-folder-noticed-for-each-file.md): a LAN fetch took seconds: each block served walked its folder and claims in the node's one loop, per file, and read a signature over a whole import; guards `whats_served_is_noticed_together_a_moment_after`, `whats_noticed_of_what_was_taken_links_only_to_that`
- [a-breath-before-the-keep](lessons/a-breath-before-the-keep.md): a block added with --copies 1 got copied out: an import's breath clock ran while it waited for the lock, so it committed the block before its keep; guard `a_breathing_batch_counts_from_when_it_has_the_lock`
- [every-tomb-read-to-connect](lessons/every-tomb-read-to-connect.md): members connecting and the node's own trims held it for seconds: queries about one key read whole tables, and signatures were read whole to list CIDs; guards `what_connecting_and_trimming_ask_reads_no_whole_table`, `whether_a_volume_is_shared_is_looked_up`, `a_tomb_follows_what_its_gone_claim_was_about`
- [a-leaf-let-go-wrote-its-file-again](lessons/a-leaf-let-go-wrote-its-file-again.md): a trim letting go of one leaf of a kept file wrote all the rest of it out, up to 35 s in the event loop; holes are punched now; guard `a_leaf_going_leaves_a_hole_in_its_kept_file`
- [miny-ran-only-while-logged-in](lessons/miny-ran-only-while-logged-in.md): the relay's node stopped at each logout, lingering being off; look at when a service started before blaming the network
- [a-repeated-block-read-32-gb-again](lessons/a-repeated-block-read-32-gb-again.md): each restart read 17.7 GB of disc images again, shutting the node out of the database for 3.5 min; a stall always 1.00 s long is a wait for the lock; guard `a_file_with_a_block_again_is_known_as_unchanged`
- [space-all-but-free-buys-a-second-copy](lessons/space-all-but-free-buys-a-second-copy.md): `lost` flaked as a nearly empty member rightly took a second copy: node loss is measured, whatever `--copy-loss` says; its members run at 10M now
- [a-scan-held-miny-45-s](lessons/a-scan-held-miny-45-s.md): the lost scan looked up every block in one go, 45 s on miny with no ping answered, so members dropped it; a page at a time now, guard `a_scan_looks_up_a_batch_at_a_time`
- [a-lost-report-kept-itself-alive](lessons/a-lost-report-kept-itself-alive.md): the lost scan took its own old reports for reasons to miss a block, and reported garbage lost; guard `a_report_of_a_lost_block_is_no_reason_to_miss_it`
- [a-notice-sent-once-was-lost](lessons/a-notice-sent-once-was-lost.md): a copy held without what links to it was denied after a week; a node now asks daily what links to what it can't place; guard `what_links_to_a_block_is_had_by_asking`
- [a-collected-sign-broke-the-chain](lessons/a-collected-sign-broke-the-chain.md): collecting a sign left a gap in its key's chain, so revoking the key would have trusted nothing before it; guard `a_collected_sign_keeps_its_place_in_its_chain`
- [a-tag-taken-away-never-came-back](lessons/a-tag-taken-away-never-came-back.md): a tomb is permanent and tag claims had no counter, so a tag removed could not be given again, silently; guard `a_tag_taken_away_can_be_given_again`
- [a-commit-left-two-files-out](lessons/a-commit-left-two-files-out.md): staged by hand, a commit missed two changed files, so its tests didn't build though the checks passed; guard: `git diff --name-only` after staging
- [a-batch-s-claims-dont-count-yet](lessons/a-batch-s-claims-dont-count-yet.md): claims put in a batch are signed as it ends, so nothing asked within it sees them; guard `extended_attributes_are_said_of_a_files_contents`
- [a-fetch-that-failed-was-kept-as-the-answer](lessons/a-fetch-that-failed-was-kept-as-the-answer.md): a block a job couldn't fetch was ENOENT to it, and its exit 1 kept as the answer everywhere; guard `a_job_given_what_isn_t_here_and_can_t_be_fetched_makes_nothing_kept_till_it_can_be_read`
- [an-unanswered-want-was-taken-for-missing](lessons/an-unanswered-want-was-taken-for-missing.md): a fetch took a dropped connection's unanswered want for "missing", so reads failed while the only holder was on a hotspot; guards `a_member_whose_connection_dropped_is_asked_again_once_it_s_back`, scenario `rejoined`
- [a-wrapper-hid-the-batch](lessons/a-wrapper-hid-the-batch.md): parallel flatfs writes never ran, as the Rc a volume holds its store in didn't forward the new defaulted `put_many`; then rclone serialized writes through one `.temp`; guard `a_store_shared_by_rc_puts_its_own_batches`
- [an-unlink-took-the-write-lock-twice](lessons/an-unlink-took-the-write-lock-twice.md): untag on rm under `tags/` took the write lock the FUSE handler already held, hanging rm in D state; guard `removing_a_file_under_a_tag_untags_it` holds the lock as the handler does
- [a-set-from-elsewhere-took-what-the-rules-skip](lessons/a-set-from-elsewhere-took-what-the-rules-skip.md): coming into step with another device's set dropped the work directory whole, deleting what the rules skip (`*.part`); guard `what_the_rules_skip_outlasts_a_set_from_elsewhere`
- [a-tag-heard-after-the-save](lessons/a-tag-heard-after-the-save.md): a tag reaching a node after the file was saved over stayed on the old version (mesh `edits` 1 in 8); guard `whats_said_late_of_a_file_saved_over_is_carried_to_it`
- [a-remote-volume-made-every-file-op-slow](lessons/a-remote-volume-made-every-file-op-slow.md): on Drive each file op is a round trip: startup read 936 identity files (9.5 min), trim uploaded inside the write transaction (86 s), an unguarded step died; guard `a_dissolved_claim_known_by_its_name_isnt_read_again`
- [a-subreaper-that-never-reaped](lessons/a-subreaper-that-never-reaped.md): hk shell adopted orphans as a subreaper and never reaped them; 11,354 zombies
- [request-ids-are-counted-per-protocol](lessons/request-ids-are-counted-per-protocol.md): an advert and a push shared an id; one audit took the other's answer and the other waited forever (the `thin` flake)

## Episodes

- [2026-12-01-structure-and-superblocks](../primary/episodes/2026-12-01-structure-and-superblocks.md): placement per volume, structure copies, superblocks, this directory
- [2026-12-03-logo](../primary/episodes/2026-12-03-logo.md): first logo drafts for holokeep and data soup
- [2026-12-03-bittorrent](../primary/episodes/2026-12-03-bittorrent.md): a talk about bridging BitTorrent
- [2026-12-05-users-named-by-first-events](../primary/episodes/2026-12-05-users-named-by-first-events.md): the recovery code, hidden next key, Amino's kept peers, and users named by first events (0.4.0 to 0.5.0)

## Always recalled

The notes in `agents/harness/`, listed in its `MEMORY.md`.
