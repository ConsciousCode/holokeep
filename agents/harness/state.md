---
name: state
description: "where holokeep stands now: what's built, and what's known not done yet (Amino phase two, shared-volume unmarking, superblock refresh, and more)"
kind: state
date: 2026-12-01
modified: 2026-12-25
metadata:
  type: project
---

Where things stand. Replace this page as things change; history is in
git and in the watch.

- **Amino phase one is done**: serving and announcing public claims,
  fetching as sessions, AutoNAT, delegated routing, HTTP gateways, QUIC,
  the relay client with DCUtR, and relay reservations behind a NAT.
- **Placement per volume is done** (steps 1 to 3), with structure
  copied off the default volume and superblocks.
- **Logo drafts** in `static/logo/` (2026-12-03), uncommitted until the
  user picks.
- **Finding without hierarchy** ([[finding-without-hierarchy]]),
  0.8.3 to 0.8.8 (2026-12-09): `name@@/` numbered versions, tag queries
  (`,` `+` `-`), names under a tag (first known keeps a name, the rest
  `~mark`), collections as folders of what's tagged `collections`,
  `ext:` tags on `hk add`. Left: the `ext:` backfill script, MIME types
  (for discussion), views for "the soup at time X", 9P servers in
  `machines/*/root`. Bind mounts shelved.
- **Lost blocks** (0.8.10 to 0.8.11, 2026-12-10): rehoming no longer
  deletes one-chunk files ([[a-blob-that-was-its-own-block]]); the lost
  scan asks members rather than fetching, reports only when all
  answered, and takes back wrong reports ([[no-answer-isnt-no]]).
- **Amino's answering** (0.8.12, 2026-12-10): `is_public` and `same_as`
  no longer scan whole tables per want, which held miny at 100% CPU
  ([[the-planner-started-at-the-wrong-end]]).
- **Amino's connections** (0.8.13): trimmed to a quarter of the
  open-file limit, refused past half the RAM ([[kubo-never-hangs-up]]);
  miny had crashed every ~35 min; confirmed better (peaks ~50%).
- **Dissolved-claim lookups** (0.8.15): from the target, not by
  `claim IS NULL` through every lost report; held miny at ~90%.
  Confirmed: miny settles ~30% on 0.8.15 (2026-12-10). Further cuts
  left open: a `(peer, seen)` index for `Sightings::expire`, the lost
  cursor resetting on start, `volume::generation` on the Amino tick.
- **Lost scans** (0.8.16): a batch at a time, settled per batch; with
  members away, only take back; `scan-lost` says what it started
  ([[a-scan-that-said-nothing]]). Before, no scan took anything back:
  ~94k false reports on ender, ~82k on miny, wait on the next scans.
- **Starting while busy** (0.8.17): the daemon waits out another writer
  before opening its node; theseus had crash-looped, killing its mount
  mid-commit each time ([[a-busy-start-undid-its-mount]]).
- **Prepared statements** (0.8.18, 0.8.19): `volume::generation` (~12%
  of miny's Amino thread) and the other hot uncached statements use
  `prepare_cached`, and each connection keeps 1024, not rusqlite's 16
  ([[sixteen-statements]]). Re-profile miny's main thread in a busy
  stretch to measure.
- **One-chunk files** (0.8.21): fetching a small file's leaf no longer
  swaps it for its layout, which made ROMs on theseus read as EIO on
  ender ([[a-one-chunk-file-swapped-for-its-layout]]). Since 0.8.22 the
  mount logs what each EIO stands for, and what no member had.
- **Disconnect causes** (0.8.20): miny drops ender, theseus and bubby
  every few minutes with Noise "decrypt error", only on connections from
  the home's public address, never inside the home; miny's kernel sees
  no bad checksums. Navi's flow offloading turned out to be off already;
  it calmed overnight and the user shelved it (2026-12-11), saying odd
  topologies shouldn't cause trouble if the design is right.
  **Not hk's doing** (2026-12-15): what home uploads is altered on the way
  out. sshd on miny logged 52 "message authentication code incorrect" from
  home that month; uploads of 50 MB to Cloudflare broke with "bad record
  mac" 8 times in 12 from ender, 5 in 6 from theseus; miny downloaded 12
  of 12 whole, and ender to theseus was whole over 800 MB. The user joined
  ender straight to Comcast's box and 0 of 6 broke that way, where 5 of 8
  did through Navi right after: so it's Navi, or its link to that box. A
  failed decrypt over TCP has to end the connection. QUIC would drop the packet and have it sent again, but
  `pnet` (the swarm key) doesn't work over QUIC: the user's to decide.
- **QUIC between members** (0.10.1, 2026-12-16, [[quic-proves-the-swarm-key]]):
  beside TCP on 4011. miny's firewall has UDP 4011 open (the user), and
  UDP gets there. 0.10.1 stayed on TCP: libp2p dials 8 addresses at once and
  miny's QUIC one was the 11th, so all are since 0.10.2. Seen live with
  0.10.2: ender and miny connect over it through Navi, and 183 MiB went up
  with no drop. Members dropped miny once, its lost scan having held it 45 s
  ([[a-scan-held-miny-45-s]], 0.11.1). Not yet seen: whether punching through
  works between NATs. miny's node ran only while
  someone was logged in till 12-16 ([[miny-ran-only-while-logged-in]]).
  theseus since 0.10.0: its trims no longer hold it, and what did was the
  3.5 min after each start, its mount committing 17.7 GB of disc images again
  ([[a-repeated-block-read-32-gb-again]]), 2 min with 0.10.2,
  which still read the repeats, and noted since 0.11.0 so it isn't read: seen
  live, 114 s to 5 s at the second start.
  Committed files stay in work directories (32 GB there), as folding is off
  till what dropped the six wiki pages is found (`FOLDS`).
- **0.10.0** (schema 23, 2026-12-15): letting go of one leaf of a kept file
  punches a hole where it was, rather than writing the rest out
  ([[a-leaf-let-go-wrote-its-file-again]]), which held theseus up to 35 s;
  sightings noted together; expiring spaced out; `hk lost ls` gives each
  block's paths (`Catalog::names_of`, climbing from anchor to anchor, the
  user's design). To deploy with `hk-update`, then measure theseus's loop.
- **Lost files** (2026-12-15): 97 blocks stand as lost on ender, not ~2,000,
  the scan after 0.9.0 having taken the rest back. 13 files in the soup now
  need one: the 8 under `Unsorted/occult`, and 5 in the soup's `Downloads`.
  One of those, the film Vivarium, is whole on theseus outside the soup, in
  `/data/Videos/movies` (the missing piece checked by hash): adding it there
  brings it back. The rest are older versions, or of files gone since.
- **0.9.0 live** (2026-12-15, 18:06 to 18:38): ender's loop was held over
  250 ms 3 times, where it had been hundreds in an afternoon. theseus's
  still is, 0.5 to 1.3 s at a time, by answers to `adverts`, and by
  answers to its trims (4.6 s, once 35 s). Fetches still take seconds,
  from few samples; for 3 min after starting, its database was locked.
- **Fetch latency and tags** (0.8.27 to 0.8.33, 2026-12-14/15): work-directory
  files say their `user.hk.cid`; `tags/` percent-encodes `/` `%` NUL
  ([[tag-names-percent-encoded]]); `scripts/tag-backfill.py` (ext and mime,
  resumable, `--fix-versions`); slow events logged (0.8.29); served blocks
  noticed together, not per block, 0.8.30; version numbers skipped in
  `ext:` (0.8.31). With 0.8.31 out, theseus still took 2.8 s (median) to
  answer: noticing read signatures over whole imports, 8 MB each, and
  `ClaimStore::has` rebuilt claims ([[a-folder-noticed-for-each-file]]),
  fixed in 0.8.32 (0.6 ms a block); `lost`'s flake was a breathing import
  committing before its keep ([[a-breath-before-the-keep]]), 0.8.32;
  `blocks` wants handled ahead of other traffic, 0.8.33. theseus's repo
  moved to its SSD, `/data/.holokeep` (2026-12-15, by the user, with
  `~/.holokeep` a symlink to it): its loop went near idle, its slow
  answers from 2.8 s to 1.5 s (median). 0.9.0 (schema 22): members
  connecting and ender's own trims no longer hold its loop for seconds
  ([[every-tomb-read-to-connect]]), and paths in a repo are recorded from
  it, so it can be moved. The MIME backfill is done but for ~1,060 files;
  a rerun skips what's tagged. Left: deploy 0.9.0 and measure LAN fetches
  again (aim: NFS-like); bubby answers slowest, unmeasured inside; the
  room measure sums every holding each minute (0.57 s on ender); a second `lost` flake (one not seeing what it just
  fetched) unexplained; a mount commit took 3.5 min after restart holding
  the write lock; tiered volumes (idea); `--fix-versions` not yet run on
  ender.
- **Paths everywhere** (0.8.23 to 0.8.25, [[paths-everywhere]]): `.@@`
  is a directory's own versions (the root's at the top); `..` is lexical
  in `hk fs`; file versions show their set time (ctime always); every
  command naming a block or anchor takes a soup path (`Named`, `./` for
  a path that could be a CID, thin clients CIDs only, `hk tag
  --anchor`); the mount answers `user.hk.cid`, `user.hk.anchor` and
  `user.xdg.tags` (tags, settable; an anchor's at its top). Not done:
  the `ext:` backfill. The root holds `magiclang` as a plain folder
  with a block no member has ("DAG too deep" fetching it), so the wiki
  snapshot now stats `wiki` alone.
- **Trickle and tend queries** (0.8.14): `lost_since` pinned, keeps by
  the partial index `claims_keep`. Still open: `Sightings::expire`
  reads every old sighting each audit (needs an index on `(peer, seen)`).
  Ender's 91k reports (45 GB) wait on a scan with miny connected; miny's
  daemon runs near 100% CPU, not yet looked into.
- **Not done**:
  - Amino phase two ([[amino-phase-two]]).
  - A fetch outliving the command that started it; the user may want it
    cancelled with the command.
  - `hk block get` falling back to Amino as `cat` and `get` do.
  - A "hold no copies" setting for a relay like miny.
  - Unmarking a shared volume; refreshing superblocks on config or
    member changes; a restore attaching the volumes it names.
  - Trim, collection and audits no longer walk the DAG per block:
    what's held, for whom, and copies wanted are lookups (SCHEMA 16).
    Ender's daemon was under 10% CPU since 2026-12-02, before that. The user's direction is refcounts instead
    ([[refcounts-over-dag-walks]]), and audits and trims by local
    events ([[balance-by-local-events]]): suspects (SCHEMA 14), no walk
    while no keep states a count, a walk from the least used up by an
    indexed rank (SCHEMA 15), and audit and trim as one trickle over
    that walk, and new sightings queued for trim, are done.
    [[anchors-are-the-keeps]], accepted: phase 1 (anchors held till
    tombed, `hk anchor rm`) and phase 2 (what each holder holds kept as
    rows, `kept_reach`/`kept_edges`, SCHEMA 16) and phase 3 (the docs
    and help say anchors hold, keeps are the fixed form) done; keep
    frontiers (`beyond`, `--shallow`) removed, SCHEMA 17. `shared_with_acting` and
    `reached_by_guest` still walk up the DAG.
  - `a_new_repo_keeps_half_the_room_on_its_filesystem_as_its_config_says`
    failed once (2026-12-02) and passed on rerun: a trespasser to hunt,
    not weather. The user: "over a MB wouldn't be a rounding error would
    it?" Its slack is 1 MiB on *half* the room, so the disk moved by
    over 2 MiB between the test's `free_space` and the catalog's
    `measure`, a window of a few queries. Parallel tests alone seem too
    small for that; suspects are the repo's own database and WAL (not
    counted in `stored`, which sums block sizes) and other writers on
    the disk (the user's daemon). Which of its two asserts failed, and
    the numbers, weren't kept: next time, loop it alone and under the
    full suite and log free, stored and capacity at each step.
  - The mesh scenario `lost` flaked (about half the full runs, since
    12-03 or before): it set only one's `--copy-loss` tiny, but each
    member weighs a copy by its own, so two and three took a copy of
    `too` and one dropped its own. Fixed 2026-12-06 by giving every
    member the same copy-loss in the scenario; the wiki says members
    should agree on it. Three passes in a row up to `lost`.
  - `cache` failed once (2026-12-06): a command's reads (uses) were
    lost if the node was writing as it ended, since the last flush, on
    the catalog's drop, didn't wait. Fixed in 0.5.6: the last flush
    waits like any write.
  - `lost` (2026-12-06, 0.6.1): found. `hk add` sets off an audit, and
    a block nothing keeps is weighed by the mesh's 2 copies
    (`copies_target`'s default), so in the moment between `hk add
    --no-keep` and `hk keep add --copies 1` it was copied to three, and one
    then let its own go as one too many: nothing lost. The scenario now
    uses `hk add --copies 1`, new in 0.6.1. The user: add `--copies` "then
    we can leave them out of audits". Leaving unkept blocks out of audits
    is built but set aside (scratchpad `audit-skips-unkept.patch`, gone
    with the scratchpad): a friend holding a vault keeps what a writer
    wrote under its own uncertified key, a keep that counts for no one,
    and the blocks reach the owner only because audits copy unkept
    blocks. Done in 0.6.2 another way, the user's: a friend's node holds
    a vault as opaque blobs and audits none; the owner's vault-mesh node
    fetches door writes on each tend (`cap::wanted`), a sealed level a
    time. See decision friends-hold-vaults-opaquely.
  - The daemon dropped a SIGINT that came while it was busy (0.6.1):
    `ctrl_c()` was made afresh each time round its loop. No guard but the
    mesh scenarios stopping nodes.
  - `fork_merge` (2026-12-06): found, the test's own. Its last wait read
    two's page once, as `$(…)` in `wait_for`'s arguments; read in the
    second two was letting go of its work directory, it was compared
    against for 60 s. `same_content` reads both each try; 12 of 12 passed.
    Merging after a network change takes ~40 s: a dead connection is
    only noticed by a failed ping (10 s, 10 s to answer).
  - 0.5.7 (2026-12-06): overlay commits read only new or changed work
    files; what a mount left is committed as the next serves, not in
    FUSE init (theseus hung ~1 h per restart on 58 GB of work files);
    `hk node activity` (0.5.8's name; `doing` before) shows who holds the
    database and what each process is doing ([[commits-read-every-work-file]]).
  - Anchors left unwalked in `kept_reach` after the user was named by a
    first event (2026-12-05), on ender and theseus. 0.5.7 rebuilds once
    on upgrade and walks missed holders daily, logging the count. 0.5.8
    closes the likeliest cause: opening a repo with a stale `authorized`
    table recomputed it without rebuilding reach ([[holders-left-unwalked]];
    unproven on the machines).
  - 0.5.9 (2026-12-06): what's committed is folded out of `work/` into
    the shards (or the database if small), so `work/` holds only what's
    uncommitted, open to write, or skipped by rules. The user asked for
    this ("work is the directory used for when we don't know the hash
    yet"). Theseus's first 0.5.9 mount folds its ~48 GB in the background.
  - Folding is off outside tests since 0.5.12 (`FOLDS` in
    `src/mount/write.rs`): six wiki pages went from the first commit after
    ender restarted on 0.5.9, cause not found ([[wiki-pages-gone-after-a-fold]]);
    the user agreed ("maybe we should turn it off?"). Theseus was mid-fold
    on 0.5.9. Gone marks are logged with the asking process (0.5.11).
    Shard blobs are 0400 (0.5.10).
  - Modes and mtimes (0.6.0, SCHEMA 20, [[modes-in-unixfs]]): kept on
    each committed file's root in UnixFS, shown by the mount, set by
    chmod, touch and create, written out by `hk get`. The first commit
    on 0.6.0 gives every file in a work directory a new root (same
    leaves). A mode taking away the owner's read or write is kept as
    0600. Older builds read the roots; their UnixFS store keeps them as
    raw blocks. Not yet: `hk add --preserve`, directories' modes and mtimes
    (the user: add modes "whenever is convenient ... it might cause issues
    later if we forget"; a directory's mtime moves only when its node is
    rewritten anyway, but the mount's own work in `work/` moves real
    directories' mtimes), an
    mtime-only change re-fingerprinting instead of copying the
    committed blocks out first.
  - `hk node version` says whether the node and mounts run this build
    (2026-12-03): use it before assuming a restart took.
  - Who a mesh user is on each machine ([[users-map-to-local-uids]],
    2026-12-03): account, then `[[user]]` in config, else nobody;
    `hk account as`; served anchors' attaches carry the uid.
  - The machine's shell ([[shell-served-by-the-node]], 2026-12-04):
    `[[serve]] shell = true`, served by the node; `hk shell <machine |
    anchor | path> [command]`, the machine's shell found through its
    machine anchor ([[machine-anchors]]), shown in the mount's
    `machines/`. Refusals name the machine and the reason. Repos are made
    700; a file's mode only matters if nothing above it is closed
    (`src/private.rs`). A device gets a shell only once the user's root
    key gives it `/serve/shell` (`hk device grant`, `invite --grant`;
    [[serve-grants-by-root]], 0.3.0); refused with EPERM till then.
    Tunnels to a machine's own ports (`tunnel = true`, `hk tunnel`,
    `/serve/tunnel`, 0.3.2), served by the shell's server. A member from
    before grants takes up its user's; revoking a device takes its
    /mesh/machine (0.3.1). Not yet: PAM sessions, guests' machines by
    name, tunnels to other hosts, taking back what a revoked device knew
    (swarm key, read keys, root key). Revoking reaches every mesh of the
    account, the anchors the device served, `machines/`, hosts and open
    sessions (0.3.3, [[judged-once-at-connect]]).
    `hk device passphrase` seals the root and vault again and retires
    the old seals (0.3.4). `hk device recovery` commits the root, once,
    to the next key, sealed under a recovery code (0.4.0, SCHEMA 18, a
    `next` claim), by the next key's hidden name (sha2-256, 0.4.1). A
    user is named by their first event, a `user` claim (0.5.0, SCHEMA
    19, [[user-named-by-inception]]): new users from the first invite,
    which prints the code; older ones by `hk device recovery`, once,
    each machine taking the name up as it hears. Root keys stand for
    their user, so nothing moved. The user ran `hk device recovery` on
    ender on 2026-12-05. Next: rotation.
    The user's order from here (2026-12-06): "root rotation,
    devices/named roles, then move user utilities up to after that":
    rotating the root key, devices apart from machines and named roles,
    then adding files and reading as another account through the daemon,
    then shared anchors.
    Rotation is built (0.7.0, SCHEMA 21,
    [[rotation-re-signs-and-duplicity-voids]]): `hk device rotate` takes
    the passphrase and recovery code, signs a `rotate` claim and the old
    root's say again with the new root in one sign, and prints a new
    code. The `root_chain` view works out each user's root events.
    On 2026-12-07 the user moved user utilities ahead of devices and roles,
    and widened roles into groups beyond any one mesh
    ([[groups-beyond-the-mesh]], proposed); the owner's own device key is
    opt-in for existing repos ([[owner-device-split-opt-in]]). User
    utilities are built (0.7.1): the host's users add and read through a
    shared daemon, their own `hk` importing and writing files, the daemon
    passed only blocks (`get`/`put` on the socket), so no descriptors.
    Devices apart from machines are built (0.8.0,
    [[a-split-machine-is-only-a-machine]]): `hk device split` gives the
    owner's account `accounts/<uid>.key`, retracts node.key's certificate
    and re-signs what it alone signed; the machine stays the mesh's by
    `/mesh/machine`. The machine founding a mesh splits at the first
    invite; joiners split by hand. The user's ender, miny and theseus are
    unsplit till they run it. Next: groups (design first, with the user),
    then shared anchors.
    The mount takes hard links (0.5.1, [[hard-links-are-second-names]]):
    a second name in the same anchor, by block or copy, writes not
    shared. Anything moves between anchors as a rename (0.5.2 mount
    points, 0.5.3 the rest), where `mv` used to copy the tree and empty
    any anchor mounted in it; overlay marks hold their blocks from
    collection till committed. A hard link to a file anchor is a mount
    point (0.5.4). Next, by the user's word: bug catching, then back up
    to user utilities. Fixed in 0.5.5: a stale path inode that's become
    a mount point (as `hk fs anchor` makes one from outside) goes on into
    the anchor (`through_mount_point`); `hk fs` asks a running mount to
    commit first (`.commit-now`), so sees what was just written though a
    busy anchor's pace is 120 s. The mount still never tells the kernel
    of outside changes (fuser's notifier unused: the lock on changes
    could deadlock against it); not needed so far.
    Amino keeps its peers
    and joins by bootstrap peers only while too few were kept
    ([[bootstrap-peers-to-join-only]], 0.4.1).
    DIDs, ACL inheritance and global permissions wait on what shells and
    shared anchors show is wanted.
  - `hk account ls` lists a repo's accounts (2026-12-03). Ender's
    "second user", uid 2147484648, is the owner's own vault
    (`0x8000_0000 | 1000`, made 2026-11-21, as every daemon's
    `keep_published` opens it): no keeps, nothing signed, so nothing
    protected yet. The "live keep" said of it before was an
    inference from `visible_to_others`'s cost, never checked.
  - Placement units ([[placement-units]]).

## Open since 2026-12-16

- **0.11.3 seen live** 2026-12-16: every machine's scan reported 0 lost. Blocks
  held past a week that nothing accounts for: bubby 1,374 (from 1,752), ender
  593, theseus 439, miny 148. They're garbage, not a fault: insides of old
  versions, whose tops are unkept, and condemned or yet to be sampled. A block's
  sampled about every 3 days on ender (`Catalog::sample`, 256 a minute over
  1.2 million ids), then waits its grace, and what's under it goes after it.
- **0.12.0 (schema 25) is being seen live** (ender's first batch went on time, 20:40 on 12-16; the bulk comes later): false lost reports and their
  tombs, 42% of ender's claims, come due for collection from the evening of
  2026-12-16 and over the week after, about 334,000 claims on ender. Collecting
  goes in turns of half a second, and a collected sign leaves a stub
  (`sign_stubs`) so its key's chain holds ([[a-collected-sign-broke-the-chain]]).
  Signs collected by older builds left gaps that stay, unless a member has them.
- **LAN fetches, measured 2026-12-16 from ender on 0.12.0** (blocks one machine
  alone held): small ones on theseus 15 ms asked first, about 120 ms through
  miny; 1 MB 56 ms and 157 ms. 0.12.2 asks the nearest first: measure again
  once it's deployed. Left to gain: a member that hasn't got it is still asked
  before one that has, and one that's busy is waited for (bubby once took 1.6 s
  to say it hadn't a block).
- What links to a copy just sent is remembered only in memory till it's
  settled (0.12.1, [[a-notice-sent-once-was-lost]]): a node stopped in those
  moments loses tags on it, for that member. The guests' half of that fix has
  no test of its own.
- **Claims that went missing are mended by comparing** (0.12.3,
  [[compare-whats-said]]), within a `ttl` of both machines running it. Counted on
  2026-12-16 before it ran, blocks both hold whose standing claims differ:
  ender–miny 57, ender–theseus 93, ender–bubby 58, miny–theseus 71, miny–bubby
  76, theseus–bubby 129, of 130,000 to 270,000. Counted again on
  2026-12-17 at 12:36, every pair differs on 0. Don't set the cursors back: it
  would hand back what's being collected.
- **Fetches at home** (0.12.2), timed the same day: 1 MB from theseus takes 59 ms
  whichever member its hash would have asked first (157 ms by way of miny
  before), from bubby about 150 ms, its port being 100 Mb/s.
- `a adverts want answered` held theseus and bubby 9 s, once each, as they started
  on 0.12.6, both on hard drives and just as the mount committed what was left.
  Not looked into; worth it if it comes again or nears the 40 s ping.
- **0.12.3 and 0.12.4 hold bubby up** (0.12.5 mends it): seconds at a time, by
  comparing with every trim and noting 512 copies to its 5,400 rpm disk. See
  that `a adverts want asked held` is rare again there once it's deployed. It
  is: 5 s in the first 35 minutes on 2026-12-17, none after the tenth. What's
  left is `a push want asked`, 120 s in a burst: storing copies sent to it.
- **Folders have mtimes** (0.12.6, [[modes-in-unixfs]]), from the user: "modifying
  directories doesn't seem to update their mtimes, I think that would help with
  programs like Obsidian". A folder unchanged since, like a file imported without
  an mtime, still shows the mount's start, so it seems changed at each restart.
- The user let go of the old `School`s and `server` on 2026-12-16, and is
  clearing out Unsorted and Downloads. The watch on `~/Downloads` stays: they like
  it as a folder that adds whatever's put in it. Its anchor is mounted nowhere;
  the soup's `Downloads` is another.
- **Attributes** (0.13.0, schema 26, 2026-12-18, [[said-of-contents-and-carried]]):
  `hk note`, `hk attr`, `hk find`, any `user.*` xattr through the mount; carried with
  tags to what's saved over a file; tags can be given again; CID ends indexed. Ender's
  repo is on schema 26 since 2026-12-18. `hk find` walks it all, with no index.
  Limits: what's renamed and edited in one commit loses them, and a file not yet
  committed can't take one (ENOTSUP), so `cp -a` loses xattrs. Imports say
  `hk.mtime` (0.13.2), the earliest shown, and 1970 where none's known; some 44,500 files
  added before have none till their originals are added again, or `Takeout/takeout.db`
  (`files.mtime` by sha256) is used. **Tags by name and type** (0.13.3) are
  given to what's made, renamed or changed in the mount or a watched folder; what was
  there before needs `scripts/tag-backfill.py --apply`. **The word index** (0.14.0,
  schema 27, [[new-files-are-read-later]]): new files are read in the background, and
  `hk find` looks in text. **`derive`** (0.15.0, schema 28,
  [[derive-is-of-what-it-was]]) is done, and `hk derive run` says it of a command (0.15.1, [[a-derive-is-signed-of-one-file-read]]); `hk shell` here lists what each command made (0.15.2, `hk derive seen`). The README is split (2026-12-19): the reasons in `docs/design.md` (reasons only; the wiki has how), what's done and to do in `docs/roadmap.md`, a line a command in `docs/commands.md`. **Views** (0.15.4, [[views-start-with-unixfs]]): `src/view.rs`, lenses `data` and `unixfs`, and `hk dag get [--as unixfs] <cid> [path]`; In the mount (0.15.5, [[views-are-asked-for-by-name]]), `name@zip/` opens a file and `name@/` suggests (`src/mount/views.rs`, `src/view/zip.rs`). `hk view zip <file> <name>` links one (0.15.6, [[built-in-views-are-late-bound]]). `tar` and `gzip` views (0.15.7): `src/view/{tar,gzip,inflate,tree}.rs`. Views outside the mount (0.15.8): `src/fs/viewed.rs`, `hk fs ls`, and `src/view/through.rs`, shared with the mount. WASM views (0.16.0): `src/view/wasm.rs` (wasmi), `src/view/pieces.rs`, `views/bz2`, names in `fs::view_named`; giving a file or a tree, each file in order or from anywhere (0.17.0; `tests/views/zip` tries it). `views/xz` and `views/zstd` (0.17.2), sharing `views/hk.rs`. `@tar` goes through whichever of `views/` unpacks it (0.18.0, `Viewed::unpacked`), and a link says so: `/cid/<cid>@<program>@tar`. Programs are compiled in the background as they're loaded (0.18.2, [[wasm-compiled-once]]). **Chunkers** (0.18.3, [[chunkers-first]]): `hk add -s tar|zip|fastcdc`, programs with `gives = "cuts"` in the soup's `chunkers/` (`src/view/wasm/cuts.rs`, `chunkers/`, built by `scripts/build-views.sh`); `hk.chunker` on what they cut. `.souprules` names them for the mount and watched folders (0.18.4, `chunker=`), and a re-saved file keeps its chunker (0.18.5). **Extractors** (0.18.6, [[extractors-at-import-and-by-hand]]): `gives = "attrs"` programs in the soup's `extractors/` (`exif`, `audio`), run by `extract=` rules and `hk extract`, saying `hk.<table>.<name>`; `Importer::programs` holds chunker, extractors and what they said. No rule is built in (0.18.7, [[no-rules-built-in]]): a new soup's first commit writes `rules::FIRST` into its `.souprules`, heeded as if there till then (0.18.8). **Jobs** (0.18.9, [[jobs-wasm-first-llm-as-host]]): `hk job run`, WASI preview1 written by hand over the catalog (`src/job/`), `/in` read only, `/out` its own, no clock or randomness; had again by a `derive` from the job block. Compiled by wasmtime first and kept in `~/.cache/holokeep/jobs` (0.18.10). Standing jobs (0.18.11, [[standing-jobs-are-open-terms]]): `hk job add`, anchors read now make a job, the node runs it and sets `--out`. `--every <while>` (given `/in/time`) and `--each <name>=<folder>` (a job per file, `out` a mirror) since 0.18.12 (`src/job/standing/each.rs`). Pins (0.19.0, [[pins-are-keeps-on-machines]]): `hk keep add --on <machine>`, a keep with `on` (SCHEMA 29), `src/pin.rs`, fetched in the node's `tend`, passed over by trim; a pin on either of a machine's keys (node's or account's, `Catalog::mine`) is its own since 0.20.0 ([[a-machine-has-two-keys]]). Standing jobs stand in the soup since 0.20.0 ([[standing-jobs-stand-in-the-soup]]): `jobs/<name>.job` (dag-json), run by the pinned machine online, else the holder of the file ranking first by rendezvous (`standing::may_run`, `Node::online`, which `Node::take_online` hands over when a lone node joins a mesh, [[a-node-replaced-under-a-thread]]). Next: `hk.ask`, then long life; keeping `hk job run`'s results undecided. IDEAS.md is committed since 2026-12-20 ([[ideas-are-versioned]]). Waiting for a reason: UnixFSv2 and views over blocks ([[linked-views-are-opaque-to-ipld]]).
- **0.21 to 0.22.11** (2026-12-20 to 12-25): `hk.ask` (0.21.0) and forwarding asks to a machine with a key (0.22.0); jobs `jobs/tag` and `movie-facts`/`tag-movies` pinned on theseus with IMDb data there; an `--each` job's `attrs.toml` and tags said of the file, with `unreviewed` till taken away (0.22.4, [[job-tags-are-unreviewed-till-looked-over]]), and `rm tags/unreviewed/*` takes it away (0.22.10; 0.22.11 fixed its double lock, [[an-unlink-took-the-write-lock-twice]]). Fetching waits for a member that left a want unanswered till it's heard from (0.22.8, [[an-unanswered-want-was-taken-for-missing]], mesh `rejoined`). A let-go anchor's overlay is let go of (0.22.6, confirmed on ender). `hk shell` has `~.` (0.22.7); commands look a just-written path up again after asking the mount to commit (0.22.9). PAM sessions put off ([[pam-waits-for-a-reason]]). Ender runs 0.22.11; the user's `hk-update` carries it to the rest.
  **On trial**: notes related to a message brought up unasked, by words (`.claude/hooks/recall.py`, its log `agents/primary/private/recalled.jsonl`, [[recall-is-pushed]]). **To talk over**: an inventory and cues for what's
  forgotten; agents' memory; `note` as claims with its SQL a cache, which needs "claims
  since a point".
- **`name@^/`** (0.12.11, [[parents-are-name-at-caret]], replacing 0.12.10's
  `@=`): links to each folder a name's block is in; `cid/<short>` and
  `anchors/<short>` link to the full CID, and `hk fs` takes short names there too.
  `hk fs stat` says `within` for the anchor a path is in, `anchor` for a mount
  point's. `hk fs` doesn't take `@^` or `@@`: put off, as the user agreed, till
  something more general does both.
  An unmounted anchor `…qmmhd4penyyy` mounts the wiki anchor a second time (and
  has its own `.obsidian`): told the user.
- **Keys by name in listings** (0.12.9, [[keys-shown-by-name]]): each machine
  names its account key `<login>@<host>` when its daemon restarts on 0.12.9.
- **Short CIDs in listings** (0.12.8, [[cids-shown-by-their-end]]), and `hk lost ls`
  only of what's there now (0.12.7, `--all` for the rest). A thin client, or a user
  of another's repo, is still shown and asked for full ones. Peer IDs are in full.
- `looking for what's lost` still holds miny 9 s before the first batch:
  `walk_missed_holders` or `forget_gone_kept`.
- A node stopped doesn't close its QUIC connections, so members find out by
  ping, 40 s later, where TCP told them at once.
