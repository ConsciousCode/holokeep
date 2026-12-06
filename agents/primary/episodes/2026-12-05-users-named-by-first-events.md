---
name: 2026-12-05-users-named-by-first-events
description: "the recovery code and next-key commitment (0.4.0), hidden by sha2-256, Amino keeping its peers (0.4.1), and a user named by their first event, with the one-time naming of older users (0.5.0)"
kind: episode
date: 2026-12-05
metadata:
  type: project
---

Session `b6ebcb71-b473-4354-9509-33398b151b0d` (continued after
compaction; its start is in [[2026-12-01-trim-scans]]).

**Done.**
- 0.4.0: `hk device recovery`, committing the root once to a next key
  sealed under a recovery code. SCHEMA 18, with a fixture.
- 0.4.1: the commitment by the next key's hidden name (sha2-256 of its
  protobuf public key), and the sealed block bound to that name. Amino
  keeps its routing-table peers in `amino-peers` and joins by bootstrap
  peers only while fewer than 20 are kept; RSA and ECDSA peers are never
  kept ([[bootstrap-peers-to-join-only]]). Checked live on the DHT.
- 0.5.0: a user named by their first event, a `user` claim carrying the
  commitment ([[user-named-by-inception]]). SCHEMA 19, with a fixture.
  - The first invite names the user so, printing the code.
  - `hk device recovery` names a key-named user once.
  - Each machine takes the name up at its announce tick.
  - Root keys stand for their user in authorization, grants (founder,
    targets, signers), `[[user]]` entries and hosts, so nothing moved.
    The root anchor comes from the first root key.
  - Client tickets bring the first event.
  - Mesh tests: fixed three ordering bugs left from 12-03 and 12-04
    (`shell`, `accounts` twice).

**Surprised.**
- The rehearsal on two throwaway nodes, meshed on the installed 0.4.1
  and then renamed, froze: neither side could place the other's user
  ([[a-new-name-no-member-could-place]]). The unit tests and the mesh
  suite couldn't show it, since no build makes key-named users now.
- The whole mesh suite in order hadn't passed since 12-03
  ([[scenarios-run-by-name-hid-their-order]]).
- A background run's notification said exit 0 while its log said 1:
  my trailing `echo` again.

**Left open.**
- `lost` flakes in the full suite, on 0.4.1 as on 0.5.0: two and three
  take copies of a block one means to hold alone. In state.md.
- Rotation itself.
- Views another user was given under a root key's name aren't carried
  to the new name (none exist).
- The user still has to install 0.5.0 everywhere and run `hk device
  recovery` once on ender.

**User decisions.**
- "Let's do that first" (the commitment before roles).
- On witnesses: "it would tie us to the possibility of sybil attacks just
  to avoid a single migration ... and it wouldn't work well for meshes
  with only a few computers".
- "1. yes 2. migration 3. yes".
- On RSA peers: "we can't realistically drop rsa ... maybe a trust
  penalty?"
- "All systems go, godspeed".

## After: hard links, 0.5.1

The user ran `hk device recovery`, then hit "mv: cannot create hard
link … Operation not permitted" moving theseus's backups into the soup:
the mount had no `link`, and fuser's default answers EPERM. Built it as
a second name for what a file is now ([[hard-links-are-second-names]]),
commit "Mount: hard links as a second name for what a file is now,
0.5.1". The unit test failed with the fill taken out, so it guards the
holes a partial file would leave. User: "Yes go ahead and build that,
maybe then we can worry about hardlinking anchors".

## After: moves between anchors, 0.5.2 and 0.5.3

The user's principle: no faking mutability; a hard link to a file in a
UnixFS object links to that immutable object, promote to an anchor to
share writes. Checked their question: EXDEV was our own choice, not
separate devices (one `st_dev` for the whole mount). 0.5.2 moved mount
points between anchors as links (`mv` had copied the anchor and emptied
it) and refused renames over a mount point, a pre-existing bug the new
test found. 0.5.3 moves anything between anchors as a rename (by mark,
or the work file moved with `moved_in_place`), hard links across
anchors, and overlay marks counted as references for collection.

Surprised: the first test of `moved_in_place` passed with it removed,
since the target's commit imports the file in place again; only a write
before that commit shows it. The full suite failed `fork_merge`: my
`edits` steps throttled the wiki's commits. Moved them to anchors of
their own and added it to the lesson
scenarios-run-by-name-hid-their-order.

## After: a hard link to a file anchor, 0.5.4 (2026-12-06)

The user: hard links to anchors link the anchor; to UnixFS files, the
CID. Files are never promoted on their own, so only file anchors needed
work: a hard link to one is a mount point now, answered as a file (the
kernel checks the type a link answers with). Write bit as the anchor
flag: advised against, the user agreed it's less complexity.

The full suite found two real bugs through the new step, both left for
the bug-catching the user asked for next (in state.md): the mount never
tells the kernel of outside changes, so `hk fs anchor` then a write
within a second is EINVAL; and `hk fs` sees only what's committed, while
a busy anchor commits only every 120 s. The step now waits 2 s and uses
a fresh anchor; the run by name had passed three times, the full suite
failed it twice.

## After: bug catching, 0.5.5 (2026-12-06)

Both bugs from 0.5.4's mesh step fixed: a stale inode of a path that
became a mount point goes on into the anchor (open to write or read,
hard link; the link source needed `catch_up` first, which the test
found), and `hk fs` asks the mount to commit first through a
`.commit-now` marker, as `hk overlay rm` asks to let go. Kernel
invalidation left out: the commit and catch-up paths hold the lock on
changes, which a request holding a directory lock may wait on.

Also found: `a_new_repo_keeps_half_the_room…` raced other tests writing
to the disk (failed once in the full run, passed alone); now measured
between two looks at what's free.

## After: `lost` and `cache`, 0.5.6 (2026-12-06)

`lost` was the test: its premise (a second copy is worthless) was set on
one member only, while each weighs a copy by its own copy-loss. Every
member gets the same copy-loss now; lesson a-premise-one-member-held.
The full run after found `cache` failing once: a command's uses were
dropped if the node was writing as the catalog closed, since the last
flush didn't wait. Fixed in 0.5.6, test mutation-checked. Removed the
21 containers my KEEP=1 loops left, listed first, by literal name.

## 0.5.7 (session b6ebcb71-b473-4354-9509-33398b151b0d, continued)

**Asked.** On theseus `~/soup/server` was a broken symlink, its root "no
such block"; reading the soup seemed blocked by a big put; and a utility
to see what hk is actually doing.

**Done.**
- Theseus's mount had been in FUSE init for 45 min, re-hashing 58 GB of
  work files (overlay imports never reused fingerprints), holding the
  write lock so the node couldn't store anything. Fixed: unchanged work
  files keep their link, checked by fingerprint and range-by-range
  against the base; the start-up commit runs on the committer's thread.
- `server`: 54/55 anchors on each machine had no `kept_reach` since the
  user was named, so blocks members sent were readable only by holdings,
  which lapse in a week. Migration rebuilds once; the node walks missed
  holders daily and logs how many. Root cause not found.
- `hk node doing`: /proc/locks for the database writer, /proc per process
  (threads, CPU, disk, open files), and what the node and mount say in
  `<repo>/doing/<pid>`. It found the mount's state on theseus at a glance.

**Surprised.** How much `/proc` alone told: D state, `io` bytes, an open
work file, and byte 120 of the -shm lock. And that the index bug spans
both machines with a clean time split.

**Left open.** The cause of the unwalked holders; one `lost` failure not
reproduced; the user's question whether rendezvous should skip members
that won't hold a block (answered: refusers are already passed over;
mismatched copy-loss is a disagreement about n, not placement).

**Lessons.** [[commits-read-every-work-file]], [[holders-left-unwalked]].

## After compaction (session b6ebcb71-b473-4354-9509-33398b151b0d, 2026-12-06)

**Done.**
- 0.5.8: `ClaimStore::open` rebuilds `kept_reach` when it finds `authorized`
  stale, the likeliest cause of the unwalked holders (test
  `reach_is_walked_again_when_who_is_authorized_is_found_stale_on_opening`,
  failing without the fix). `hk node doing` renamed `hk node activity`
  (the user: "rename doing -> activity").
- 0.5.9: committed files folded out of `work/` into the shards, at the
  user's word ("work is the directory used for when we don't know the hash
  yet"; "then work on the new shard/work split"). Test
  `whats_committed_leaves_the_work_directory_and_is_shown_as_it_was`.

**Surprised.** Marks left by a rename hid committed files once the work
files that shadowed them were folded out: the fold clears marks first.
Six mount tests had the old lifecycle built in; one (`reads_go_on...`) now
passes for a better reason, as a fresh small file needs no database write.

**Decisions.** "Split first, then modes": mode and mtime in UnixFS come
next; half-built code is in `git stash`. Also, `status` and `activity` stay
separate commands.

**Lessons.** [[a-question-on-an-unchecked-premise]]: I asked the user to
choose on the claim that the mount showed work files' mode and mtime; it
never had. No guard yet.

**Left open.** Modes (stashed); the `lost` flake; theseus's first 0.5.9
mount folds ~48 GB in the background, worth watching with `hk node activity`.
