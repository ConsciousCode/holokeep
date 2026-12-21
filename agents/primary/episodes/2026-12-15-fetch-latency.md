# 2026-12-11 to 12-15, tags, and why a LAN fetch took seconds (0.8.27 to 0.9.0)

Session b6ebcb71-b473-4354-9509-33398b151b0d, after
[[2026-12-10-miny-cpu]] (same session, past several compactions).

**Done**
- 0.8.27: files and folders in a mount's work directory say their
  `user.hk.cid`; the 0.8.25 xattrs never had for anything written through
  the mount.
- 0.8.28: tag names under `tags/` percent-encode `/`, `%` and NUL, the
  user's call ([[tag-names-percent-encoded]]). `scripts/tag-backfill.py`
  tags the soup with `ext:` and `mime:`; reworked to be parallel,
  resumable and to say how far it's got.
- 0.8.29: what's slow says so: tasks over 1 s, events holding the node
  over 250 ms, members over 1 s to answer.
- 0.8.30: what's served is noticed together 250 ms later, not walked per
  block in the node's loop. The racy `lost` assertion went to its unit
  test.
- 0.8.31: version numbers aren't extensions (`libfoo.so.1` is `ext:.so`);
  `tag-backfill --fix-versions`.
- 0.8.32: with 0.8.31 out, theseus still took 2.8 s (median) to answer a
  want. Timing each call on a copy of ender's database: `ClaimStore::has`
  rebuilt the claim (17 ms), and noticing read signatures that sign a
  whole import's claims, up to 231,744 of them and 2.8 MB on average
  (39 ms), sending every claim to the member to check. Now what's
  noticed goes with only what it was reached from, unread: 0.6 ms a
  block, 450-byte notices. Guard
  `whats_noticed_of_what_was_taken_links_only_to_that`.
- Also 0.8.32: `lost` failed 3 runs in 17 in suite order against 0 in 12
  for 0.8.31. The cause: a breathing import's clock started before it
  had the write lock, so after a second's wait it committed a block
  before its keep and an audit copied it out. Guard
  `a_breathing_batch_counts_from_when_it_has_the_lock`; 12 of 12 after
  ([[a-breath-before-the-keep]]).
- 0.8.33: `blocks` wants and answers are handled as they come; other
  traffic waits in order; a connection's events go after what waited.
  Guard `a_want_for_blocks_goes_ahead_of_what_waits`.
- Checks for each: clippy ×3 and `cargo test --all-features` (703 at the
  end); the full mesh suite passed for 0.8.32 once and 0.8.33 twice.
  Committed, pushed and installed on ender.

- The user moved theseus's repo to its SSD (`/data/.holokeep`), and
  ender was hard reset as its screen wouldn't wake. Its database and
  shard files came through whole, and the MIME backfill had in effect
  finished: 122,081 of 125,565 files tagged.
- 0.9.0 (schema 22): what held ender's loop. Members connecting cost
  3 s, 7 s and 3 s, working out the grants; its own trims 1 to 25 s.
  All were whole tables read for one key, or claims read whole to list
  their CIDs ([[every-tomb-read-to-connect]]). Also in it: paths in a
  repo are recorded from it, as theseus's mount couldn't find 29 work
  directories once its repo moved (guard
  `a_moved_repo_finds_its_work_directories`), and `tag-backfill.py`
  skips what an earlier run sniffed.

**Surprised**
- 174,000 tombs on ender, nearly all of lost reports taken back.
- About 55% of ender's soup is only on other machines.
- theseus's repo sits on two 5400 rpm laptop drives (8 GB of cache for a
  13 GB database), with a free SSD at /data.
- One signature can sign a quarter of a million claims, and every tag
  led to it.
- A one-second timer started before a lock was taken caused a mesh
  flake two scenarios away from it.
- I "fixed" signature chains being noticed, then found claims' backrefs
  are only their targets, so it couldn't happen, and took it out.

**Left open**
- The user deploys 0.9.0 with `~/bin/hk-update`, then LAN fetches get
  re-measured (aim: NFS-like).
- Eight files under `Unsorted/occult` are lost, reported 11-28 to 12-04:
  on none of ender, theseus or miny; bubby unchecked. About 2,000
  blocks stand as lost in all, and nothing tells the user.
- The room measure sums every holding each minute (0.57 s on
  ender).
- A second `lost` flake: one not seeing a block it had just fetched as
  two made good the report. Unexplained.
- A mount commit took 3.5 minutes after a restart, holding the write
  lock. Tiered volumes are an idea, not a design.
- `--fix-versions` hasn't been run on ender.
- bubby was never measured (Ezra's machine; ssh there was blocked).

**User decisions**
- "maybe urlencode? `mime:text%2fplain` isn't pretty, but it's
  consistent"
- "I don't think tagging .7z.001 separately actually gets us anything
  because it doesn't make sense in isolation anyway"
- "Go ahead and write that versioning heuristic and the fix-up pass,
  maybe under a flag"
- "You can do 1 and 2" (the query fix and taking work off the node's
  loop); the SSD move is theirs, and they did it.
- "Yes let's do those": the members and grants stalls, then work
  directories recorded from the repo.

## After 0.9.0 went out (2026-12-15, evening)

- The user asked whether miny need disconnect on a decrypt error, and
  whether packets out of order cause it. It must, over TCP, and they don't:
  data uploaded from home is altered on the way out, for ssh and for TLS to
  Cloudflare as much as for hk. `agents/harness/state.md` has the counts.
- I'd taken `KEDyt` for theseus in the logs; it's bubby. theseus is `DDdiK`.
  A node says its own ID when it starts: read that first.
- **Left open:** which box alters it (upload from something joined straight
  to Comcast's); whether the mesh should speak QUIC; what `adverts` answers
  hold theseus's loop for.

## 0.10.0 (2026-12-15, night)

- The user tried the upload straight on Comcast's box: none of 6 broke.
  Through Navi just after, 5 of 8 did. So it's Navi, or its link there.
- theseus's stalls were kept files written out again for one leaf let go
  of; holes now, 5.1 s to 3.9 ms ([[a-leaf-let-go-wrote-its-file-again]]).
  Measured on theseus, on a copy of its database and fresh repos, all
  deleted after. The copy's volumes still named the live shards: I
  repointed them before running anything that deletes.
- `hk lost ls` names files. The user's design, in their words: "we could
  crawl up to the nearest anchor, move to the present value, then keep going
  until we reach current root to avoid the issue of backrefs including
  outdated structures."
- I'd said about 2,000 blocks were lost; 97 are, by then.
- **Left open:** whether the mesh speaks QUIC, and what stands in for the
  swarm key there (the user asked what the issue with strangers is);
  telling the user when something's lost, unasked; a crash between a part's
  second name being made and the commit leaves a stray name in `.parts`.

## 0.10.1 (2026-12-16)

- Vivarium's back, from theseus's copy. The user lets the rest go: "Occult
  and Downloads luckily don't matter that much."
- `target/debug/incremental` was 192 GB, which `cargo sweep` never touches.
  Deleted, and incremental builds turned off: "Ideally we shouldn't let it
  get over 10 GB, longer compile times are well worth it".
- miny's node ran only while someone was logged in
  ([[miny-ran-only-while-logged-in]]). The user turned lingering on.
- QUIC between members ([[quic-proves-the-swarm-key]]). Two new nodes on one
  network came out on QUIC where TCP was meant. I guessed at two dials at
  once spoiling each other, and leaving QUIC out of the first changed
  nothing (8 of 12, against 6 of 8). Counting sockets showed TCP had been
  there all along, with Kademlia's own dial beside it.
- 0.10.1 live stayed on TCP to miny: its QUIC address was the 11th of 11 and
  libp2p dials 8 at once. 0.10.2 dials all.
- theseus's stalls that were left were waits for the write lock after each
  restart ([[a-repeated-block-read-32-gb-again]]).
- 69 containers left from stopped mesh runs deleted, the user agreeing; I'd
  said 79, adding up wrong. Their 21 networks too.
- `lost` failed in 0.10.2's second whole run: the test's fault, not hk's
  ([[space-all-but-free-buys-a-second-copy]]).
- 0.10.2 live: ender and miny connect over QUIC; 183 MiB went from home to
  miny through Navi in 79 s, no disconnect, no decrypt error. theseus's start
  still stalled, 2 min: 0.11.0 notes what it read. Members dropped miny once,
  its lost scan having held it 45 s: 0.11.1 ([[a-scan-held-miny-45-s]]).
- 0.11.1 live: theseus's second start 5 s, from 114; miny's scan dropped no
  one. It also showed 1,223 reported lost wrongly, two of them held
  by bubby, which denied it, and eight really gone: see `state.md`.
- 0.11.2: the user asked what referenced the eight, and nothing did but our own
  lost reports ([[a-lost-report-kept-itself-alive]]): garbage, never lost. A
  lost scan reports only once everyone's really been asked. A node asks what
  links to what it can't place ([[a-notice-sent-once-was-lost]]).
- 0.11.3: a member gone a whole `ttl` isn't waited for ([[gone-after-a-ttl]]).
  0.11.2's test of asking what links failed now and then: a notice on its way
  moved the cursor the test had set back, 96 times in 300 under load, 0 since.
- 0.12.0: the user said yes to clearing lost reports with their tombs
  ("annihilation"). Collection did it already, from that very evening; I'd told
  them it never would, and hadn't read it. But a sign collected broke its key's
  chain, a wave would have held the node for minutes, and each step read every
  name of a 231,744-claim sign: all three fixed
  ([[a-collected-sign-broke-the-chain]]). On a copy of ender's catalog, 334,071
  claims went in 117 s of work, no step over 0.13 s, then 501 signs, the
  slowest step 2.2 s.
- 0.12.2: LAN fetches measured again, 5 ms by then for what's here already. A
  fetch asked members in turn from one picked by the block's hash, so 1 MB on
  theseus took 56 ms if it was asked first, and 157 ms by way of miny, 48 ms
  away. The nearest is asked first now, by the round trips the clocks measure.
  bubby's 138 ms is its network port, which does 100 Mb/s and no more. (I'd
  blamed theseus's Wi-Fi for a moment, which saves power and pings at 90 ms:
  hk goes by its cable.)
- **Left open:** 0.12.2's fetches measured live; 0.11.3 and 0.12.0 seen live;
  the first wave of collection.
- Signing mixed signs again: dropped, "Yeah let's stop that" ([[mixed-signs-stay]]).
- 0.12.1: a tag whose push was lost after the member asked for it is noticed
  again; its cursor had moved on. The same for what's noticed after a copy, and
  for guests; and a database busy as an answer came no longer stops a member
  being noticed at all.
- 20:00: all four on 0.12.0, each one's scan reporting 0 lost.
- 0.12.3: the user asked why asking what links to held blocks hadn't mended
  bubby's tags, and said "Ok yes, that works" to fingerprints. Members compare
  which claims stand on what both hold ([[compare-whats-said]]), on the walk, as
  an audit doesn't name every block.
- I committed 0.12.3 having run its finished test only by itself: under load it
  failed 300 times in 300, a notice on its way moving back the cursors it had set,
  the very fault 0.11.2's test had. Found by the next full run; 0 in 300 since.
- 0.12.4: `hk anchor ls --unrooted` and `hk repo trash`, from the user's ideas.
- 0.12.5: 0.12.3's comparing held bubby up 114 s in its first 11 minutes. It went
  with every trim, 512 blocks at a time, and each answer wrote down 512 copies.
  Seen within ten minutes only because I looked at its log as the user wrote. I'd
  measured the lookup (60 µs) and not the answer.
- A mutation was left in the source, its test looping for ever and the script
  killed before it could put it back. Caught by looking; the loop's bounded now.
- 2026-12-17: the user ran `hk-update` (0.12.5 everywhere) and bubby's adverts
  stopped holding it. They asked for folders' mtimes to move: 0.12.6, kept on each
  folder's root as files' are ([[modes-in-unixfs]]). I chose that over noting
  times beside the soup, as it then holds on every machine.
- 12:36, 0.12.6 everywhere: no pair of machines differs on any block's claims
  (129 for the worst the night before), 1 MB from theseus in 59 ms whoever's
  asked first, and the upgrade wrote no versions of its own.
- 0.12.7: `hk lost ls` lists only what's part of files as they are now, none on
  ender, and counts the rest. 0.12.8: listings show CIDs by their last 12
  characters ([[cids-shown-by-their-end]]), the user's wish for shorter ones.
  Counting again over every kind of hash found claims ending as their blocks do.
- 0.12.9: listings show keys by name ([[keys-shown-by-name]]). Device keys made
  by splitting had never been named, and they sign nearly everything now.
- 0.12.10 (session b6ebcb71-b473-4354-9509-33398b151b0d): `name@=/` in the mount
  ([[where-else-is-name-at-equals]]), and `cid/<short>` linking to the full CID.
  The user turned my tree of paths into a flat listing named like `tags/`. Trying
  it on the real soup, read-only, found three things the tests hadn't: the order,
  anchor values called replaced at their mount points, and 197 unkept loose
  ancestors of one folder. Each now has a test that fails without its fix.
- 0.12.11: `name@^/` replaced `@=` at the user's suggestion: folders, not copies,
  each once however many mount points reach it ([[parents-are-name-at-caret]]);
  `hk fs` takes short names under `cid/` and `anchors/`, which it had refused
  while the mount took them; `hk fs stat` says `within` and `anchor` plainly.
- `@^` and `@@` in `hk fs` put off: "the moving parts argument is compelling",
  till something more general does both.
- A workshop on what hierarchy can't hold ([[said-of-contents-and-carried]]).
  Order agreed: attributes, mtimes at import, `derive`; an inventory, and cues
  for what's forgotten, "needs more discussion". Checked on the real soup: the
  Colorado zip holds just what its folder does, and some 44,500 files have no mtime.
- 0.13.0 (schema 26, 2026-12-18): `attr` claims, `hk note`, `hk attr`, `hk find`,
  any `user.*` extended attribute through the mount, all carried with tags to
  what's saved over a file; short CIDs found by an index. Fixed on the way: a tag
  taken away couldn't be given again ([[a-tag-taken-away-never-came-back]]). The
  mesh found old contents keeping their tags, from asking in a batch
  ([[a-batch-s-claims-dont-count-yet]]). On a copy of ender's catalog a note takes
  about 0.15 s and a search about 3 s; `png`, with 23,560 found, took 7 s.
- 0.13.1: `hk note` only writes, its text one argument, and `hk attr ls|get` read.
- 0.13.2: files keep the mtime they were imported with, as `hk.mtime`; 1970 where
  no one knows.
- 0.13.3: `ext:` and `mime:` tags for what's made, renamed or changed in the mount
  or a watched folder, after the user's `unzip` came out untagged; `hk add` gives
  `mime:` too. `file` takes about 2 ms a text file, so four run at once: 1,695 small
  files took 2 s to add, and 0.5 s without sniffing.
- A test of the lost scan failed once under load: it waited for a report to change,
  not for the scan to end, so the next scan wasn't started. The test was wrong, not
  the scan.
- The trial of recall ([[recall-is-pushed]]): word matching does about as well as any
  of six embedding models alone, and a little better with one beside it.
- 0.14.0 (schema 27): new files are only noted as they're added, and read by the node in
  the background, as the user found the 4x slower add "pretty bad"; `hk find` looks in
  text by an index of words, and takes 0.55 s, not 2.7 ([[new-files-are-read-later]]).
- 0.15.0 (schema 28): `derive` claims, that one thing was made from others, and what's
  made from something changed since (`hk derive ls --stale`;
  [[derive-is-of-what-it-was]]). Left: saying `derive` without being asked.
- A hook, `.claude/hooks/recall.py`, brings up notes related to the user's message, only
  those that stand out from the rest: 41% right on the trial's messages ([[recall-is-pushed]]).
- 0.15.1: `hk derive run <command>`, by the user's rule that only what read one file is signed
  ([[a-derive-is-signed-of-one-file-read]]). 
- 0.15.2: `hk shell` with no machine watches the user's own shell, and `hk derive seen`
  lists what it made, to sign or forget. The user found `tag-backfill.py` couldn't run:
  a variable of `main` had a function's name ([[a-script-checked-only-by-compiling]]).
- 0.15.3: `hk tag add|rm` take a list, `music,live`. A thin client's `--cid` had been taken
  as a tag's name. Ideas for a shell and for WASM ([[wasm-compiled-once]]) put in `IDEAS.md`.
- The README split: 24,500 words to about 2,300, the rest moved to `docs/design.md`,
  `docs/roadmap.md` and `docs/commands.md`, checked line by line by script. Trying its quick
  start found that `hk tag add` of a file saved within the last second says "not there".
- `docs/design.md` rewritten as reasons only, 14,300 words to about 2,900: each mechanism in it was
  already in the wiki, and some of it had never been built or no longer held.
- 0.15.4: views ([[views-start-with-unixfs]]), the user's choice of dag-pb over a zip, and
  `hk dag get`, the same as Kubo's on 30 blocks. A name in a sharded directory is found
  without its other shards: 1 of over 100 fetched, in the mesh tests.
- 0.15.5: `name@zip/` and `name@/` in the mount ([[views-are-asked-for-by-name]]), the
  user's answer to my `@/` that would have picked a view. The same as `unzip`'s on four
  archives; 50,000 small files went from 155 s to 4.4 s once stretches of the archive
  were kept. A mesh step that failed at random was the script's
  ([[grep-q-failed-what-matched]]).
- 0.15.6: `hk view zip <file> <name>` ([[built-in-views-are-late-bound]]): a symlink the
  mount shows as the view, which keeps the file's contents, or follows a file anchor. Read
  on a second machine with the zip removed from both; that machine had opened the zip
  before, so its being copied there for the link alone isn't shown by a test. My new test
  hung for ten minutes by taking the inode lock twice: a new test is to be run alone first.
- 0.15.7: `src.tgz@tar/` and `log.gz@gzip`. What's deflated is read from points kept on the
  way, which zips use too. The same as `tar` unpacks from four formats, and as `gunzip`. The
  second and third views changed the interface twice: one may be a file, and one may go
  through another first.
- 0.15.8: views without a mount: `hk cat`, `get`, `fs ls` and `fs stat` of
  `photos.zip@zip/2019`. The reading moved out of the mount, so both use the same. The user
  would have further views be WASM, not built in ([[few-views-built-in]]).
- 0.16.0: WASM views, on wasmi: `views/bz2.wasm` in the soup makes `@bz2`. Measured first
  against wasmtime and Pulley, at the user's word that the interpreter comes first. My
  first limits, set from bzip2's fuel alone, would have let a loop run for over a minute: fuel
  isn't time.
- 0.17.0: WASM views that give a tree, and files read from anywhere ([[wasm-view-interface]]),
  tried by a zip written again as a program and compared with the built-in one at every byte
  changed. The comparison led to a hole in the built-in one: a member of whole 256 KiB pieces,
  with over 64 KiB of nothing after its last byte, never had its sum checked. I called it a
  bug before I had a file that showed it, and two tries passed before one did. The user saw
  that a linked view is no link to other IPLD tools, and asked when UnixFSv2 should come
  ([[linked-views-are-opaque-to-ipld]]).
- 0.17.1: the mesh's `edits` failed under load, twice. The second time the log was kept: the
  wiki had slowed to a commit every 600 s at most, partly from commits that `hk note` and `hk derive`
  ask for. Those don't count towards the pace now. I'd noted that as a suspicion and let it
  lie. The first failure's log was cut by my own `tail`, so it's only likely the same.
- 0.17.2: xz and zstd as WASM views, both said to be as long as they are without being unpacked,
  and read from any block or frame. A changed byte came back as other contents with no error, as the zstd
  decoder compares checksums only if it's told to: the test I'd written for that found it. The user
  asked why compiling wasn't nearer native speed, and my table was wrong: it had counted
  compiling as running ([[wasm-interpreted-first]]).
  Mesh `edits` failed once more, on a machine kept busy: about ten real writes in three minutes slow
  a folder to a commit every 2 minutes, and only a gap of 21 sets it a step faster. Left to the user.
- 0.17.3: commits wait by a count of them that fades ([[commits-fade]]), not by steps up and down.
  Simulating writers before choosing showed the old rule had never slowed what paused over 2 s between
  writes, and that shrinking alone, as I'd proposed, couldn't tell ten saves from a database.
- 0.18.0: `src.tar.xz@tar`, through the program in `views/` that unpacks it. A link of one names each
  view gone through, `/cid/<cid>@<program>@tar`, so it outlives `views/`; older builds take that for a
  plain symlink, and don't keep what it's of.
- 0.18.1: views compiled by wasmtime once they've run as long as compiling takes, in the background,
  going on from the interpreter's memory. The user: "I think it's worth compilation". 3 to 4 times
  as fast on 256 MB. Also from them: 20 s for autosave is "plenty", and, "way way way down the line",
  an editor for holokeep with its undo tree in IPLD (in `IDEAS.md`). They're thinking about existence.
- 0.18.2: compiling begins as a program's loaded, as the user asked: "we'll want the binary later even if
  the interpreter runs faster". Then we talked over existence (push-based recall), nothing built.
- The user's memoria (`~/soup/coding/memoria`): a DAG of memories, seeds then bounded search, ACTs. Link
  search from the recall hook's seeds, tried on the old trial: no better than words (in `recall-is-pushed`).
  The user asked whether Obsidian links need IPLD now; I said no, later as a `derive` made at commit.
- The user's 0 B videos: not hk. 165 empty files on theseus's /data/Videos, all of 2026-05-26: the user's
  in-place compression script. `mv`'s ACL message is noise (exit 0, contents whole, reproduced).
- Memoria tried against compaction (`compaction-keeps-less-than-the-tail`): the raw tail beats the summary;
  similarity and parent search alone do worse. Proposed entries: one signed IPLD kind for notes, memories and
  journal, files as a view of them; not built.
