---
name: 2026-12-01-trim-scans
description: "why ender's daemon sat at 40–100% CPU: per-key table scans in trim; fixed, symbols back in release builds"
kind: episode
date: 2026-12-01
session: b6ebcb71-b473-4354-9509-33398b151b0d
written: at the end of the session
links: [union-views-worked-out-whole, refcounts-over-dag-walks, shell-served-by-the-node, machine-anchors]
modified: 2026-12-01
metadata:
  type: project
---

**Asked.** Why hk was at 40–50% CPU on ender.

**Found.** The daemon's main thread read 2–3 GB/s of a 1.1 GB
`blocks.db` from cache. Trims ran back to back (one that lets go of
anything sets the next going at once), each about a minute on the one
loop, so both members dropped as each ended. The live daemon couldn't be
profiled, so a copy of the database ran as a throwaway node under gdb
with a build that had symbols, and `hk node trim` reproduced it. The
samples landed in `Trim::start`: `droppable_volumes` through `can_drop`
(55%: a scan of `sightings` per volume per key), `copies_wanted` (28%:
the recursive walk) and `visible_to_others` (14%: `holdings WHERE uid !=
?1`, a scan of every row).

**Done.** The droppable volumes are worked out once per batch and passed
to `can_drop` (15.5 s to 9 ms per 512 keys); the holdings check reads
`uid < ?1 OR uid > ?1`, which searches the primary key. The release
profile keeps symbols again (`strip = "none"`, 28 to 45 MB), at the
user's say, so stacks can be read. Lesson `union-views-worked-out-whole`
extended with the profiling recipe; the user's design direction recorded
as `refcounts-over-dag-walks`. To-do: ender's daemon restart ticked.

**Then.** With trims fast, they still ran back to back: any trim that let
go of anything set the next going at once, and each let go of about 3
of 100 it looked at. The user set `perf_event_paranoid=1`, and perf on
the live daemon showed trims 59% of its time, audits 25%,
`copies_wanted` 68% across both. Now a trim the pressure started pauses
the next by the share it let go of (`trim_pause`: duty cycle equal to
that share, at most `PRESSURE`), as the user put it, a sample being
"informative to how much to expect with the next one". Wiki's
"Replication and Retention" says so.

**Then, audits.** The user asked whether audits could follow just what's
under-replicated, updated as members come and go, and to look at
trimming as a trickle. Written up as `balance-by-local-events`
(proposed, three steps); step 1 done: a `suspects` table (SCHEMA 14,
fixture `2026-12-02-suspects`) fed by members' drops, `forget_peer` and
`expire`, and the random sample cut from eight visits a sighting's life
to one. Whole mesh suite passed. Fixtures never held the sightings
tables, which only a running node makes.

**Then, step 2 and 3.** `copies_target`: no walk while no keep states
a count (6.4 s to under 1 ms a batch), and `visible_to_others` walks
only if another user's keep counts; ender then sat under 10% CPU. The
user took the shortcut, leaving stored values for the refcounts, and
was surprised ender has two users: no commands for users exist (to-do).
Step 3's order: trims walk from the least used up by an indexed rank
(SCHEMA 15, fixture `2026-12-02-ranks`), no random sample. Merging
audit and trim into one protocol was left for the user, who chose
the combined trickle: one walk, each page audited and trimmed, trim's
pause kept, the daemon's pressure timer and the audit's random sample
gone, the walk's place kept in `audit_state`. Messages between members
unchanged. A trim with nothing to ask finished inside `trim()` before
the trickle had noted it, so its pause was lost; caught by the new
test, fixed by noting the id first, as audits already did.

**Then, the model.** Asked to unpack stored copy counts, the user saw
keeps' `copies` as nonlocal policy at the root of it and proposed
anchors as keeps (Perkeep's permanodes), copies stopping at the
nearest anchor. Worked out together: an (anchor, block) membership
kept up at commit costs only the changed path, since history only
adds; anchors are live till tombed, so no mark-and-sweep (the user's
correction: the root anchor is for convenience, tags are another way
in). Written as `anchors-are-the-keeps` (proposed), superseding stored
per-block values. New sightings now queue blocks for trim. The user
settled keeps as the immutable form ("almost a dangling anchor that
nothing references and nothing updates"), left views and shared
anchors for later, and said to start: phase 1, anchors held till
tombed, with `hk anchor rm` tombing every set. Five tests encoded the
old rule and were rewritten to it. On the way,
the wiki's claim that Amino serves don't count toward trim's order
was found stale and fixed.

**Then, phase 2 (2026-12-03).** What each keep and anchor holds kept as
rows, `kept_reach` and `kept_edges` (SCHEMA 16, fixture
`2026-12-03-reach`), mirroring the public units' reach, kept up on
arrival, keep, set, sign and tomb. Keep targets became boundaries too,
so "the nearest keep says" holds per path, and whether a block's held
climbs edges through keep targets but never into anchors. On ender's
copy: 155k rows, 32 holders, walked in under 2 s; every block outside
all reaches was unheld by the old walk too. `kept_for_acting` ~60 µs,
`copies_wanted` ~200 µs a block (was ~7 ms), `visible_to_others` 150 µs
once its claims-scan precheck went. The user asked to note that the
room test's slack of 1 MiB on half the room means over 2 MiB moved:
"over a MB wouldn't be a rounding error would it?"

**Surprised.** Every claim a repo signs with a user's own key counted
as "authorizing", so the first cut rebuilt every reach on each claim;
that masked two bugs in the test (a mutation dropping `became_holder`
passed) until it rebuilt only when the authorized keys changed. Then:
tombs are put unsigned and signed after, so a tomb's shrink has to
happen when its sign arrives. A volume's database has a claim store
but no link tables, so reaches are kept only in the catalog's own.
An all-keys `hk node trim` on the copy didn't finish in
200 s even after the fix: `copies_wanted` at ~7 ms a key over 48k keys.
The daemon trims batches of 512, so it isn't what the daemon runs, but
it's what a user typing `hk node trim` waits on. A first mesh run picked
`thin` by grepping and ran it without `shared` before it, which it
depends on: scenarios run in the order given and build on each other.

**Then, phase 3.** The wiki, README, help and comments say an anchor
holds what it is and was, a keep holds what's fixed by its CID, and a
keep of an anchor says how many copies. Found stale on the way, from
before this session: the README said a watched path's old versions are
collected after the grace period, though nothing forgets history but
`hk anchor forget`.

**Then, frontiers and versions.** The user, of keeps against anchors:
"a keep has no set option so that's not its purpose", and of `beyond`:
"the kind of thing you set 4 years ago and forget about … I would just
remove it for now". So frontiers went: the field, `--shallow`, the
`keep_beyond` table (SCHEMA 17, fixture 2026-12-03-no-frontiers), a repo
still holding one refused till it's let go of (ender had none). The user
had restarted, but `/proc/<pid>/exe` showed both processes on a deleted
binary (the phase 3 install came after their 14:46 restart), which
became `hk node version`: it finds this repo's node and mounts in `/proc`,
so even an old daemon is found, and says whether each runs this build,
another, or one replaced since it started; a `write_read` step checks it
by replacing a second mount's binary under it. The logo episode swept
into c0febd2 was untracked with `git rm --cached`, left on disk for its
own session.

**Then, users.** Ender's "second user" (uid 2147484648) was
`vault_of(1000)`: the owner's own vault, made by the daemon's
`keep_published` on 2026-11-21, with no keeps and nothing signed. The
"live keep" an earlier summary gave it was inferred, never checked:
log before you guess. The user picked `hk account ls` over account
removal or mesh-user commands: every account, what it is, its keys,
meshes, keeps and space. First cut told friends' vaults by uid ≥
`FRIENDS`, which would have called the `shared` scenario's served
account 4000000001 a friend's vault; they're told by their protected
mesh now, and the new `accounts` scenario fails if they aren't
(checked by breaking it).

**Then, users to uids.** The user weighed users against tunnelling;
users is the bigger (it's the model everything assumes, and identity
formats signed into history can't be taken back), but the mapping of a
mesh user to a local uid is the core both need, so it came first. The
user's words: "nobody is a good default for no uid"; they picked
accounts then config, nobody till config picks among several, and no
shell as nobody ([[users-map-to-local-uids]]). `runas` is a pure
function with a test per rule; served attaches carry its uid. The node
test of a served attach first got nobody: its catalog had no account
rows, as no test node signed; signing as a real repo does fixed it,
where a made-up device key or a user made the serve claim stop
counting. Breaking the serving node's uid back to none fails it.

**Then, the shell** (2026-12-04). The user, on the mapping: "mapping to
local users makes it feel more real - maybe because remote shell was a
killer app I thought of very early on". They picked a shell served by
the node itself and anchor grants as who may open one
([[shell-served-by-the-node]]). Plan 9 clone sessions on a pty, setsid
and the controlling tty, groups then gid then uid, then chdir as them;
`hk shell <anchor> [command]` with raw mode and resizes. The mesh
`shell` scenario first passed against a mutant letting nobody in:
nobody's `nologin` failed `true` anyway, so the check passed for the
wrong reason; it now looks for the refusal, and the mutant fails it.
The user also asked to commit the logo drafts after all, "to ensure it
doesn't get lost".

**Then, the first try** (2026-12-04). The user's first `hk shell` was
refused with "you act as nobody…", which was wrong on every count: the
anchor's serve claim named theseus, still on the old build ("I copied
the binary over and then forgot to restart the service"), and ender's
config was mode 664 (umask 002), so ender served nothing, said only in
its log. Their `chmod -R` of `~/.holokeep` then took every directory's
search bit, and ender's node restarted 196 times on "Permission denied"
reading config.toml; the mount, with nothing behind it, said "no such
file", which read as the anchor collected. I put the bits back on ender
(`chmod -R u+X`, then `go-rwx`: node.key and swarm.key had been
world-readable); theseus wants the same. Three commits followed, in the
order the user agreed ("Yes that sounds perfect"): repos made closed
(700) and a file's mode minding only where others reach it
(`src/private.rs`); each relay failure its own errno, so `hk shell` names
the machine and the one reason; and machine anchors, `machines/`, and
`hk shell <machine>` ([[machine-anchors]]), the user having refused a
reverse lookup as "a new kind of operation… with unclear semantics" and
asked whether `machines/` should be protocol (it's a view, like `/proc`).

**Then, machines by name and the shell grant** (2026-12-04, session
b6ebcb71-b473-4354-9509-33398b151b0d). `machines/theseus` didn't show:
keeping the machine anchor at startup lost to "database is locked", once,
silently but for a log line; it's retried on each redial tick now (0.2.0).
Versions: the user asked for the minor at each change, then "I was
thinking updating the patch … but it's at your discretion"; AGENTS.md now
says the patch per change, the minor for what old builds can't follow.
Then the shell grant per device ([[serve-grants-by-root]]). I first offered
config per machine; the user found it unscalable for dozens of devices and
proposed devices granting themselves, relying on revocation. I showed it
leaves a stolen device a self-granted shell till noticed ("it still allows
narrow privilege escalation"), so only the root key gives `/serve/shell`,
closed until given (0.3.0). The mesh `shell` scenario caught `EPERM`
shadowing "serves no shell" before the config had one: the refusal now
says no such service first.

**Open.** `shared_with_acting` and
`reached_by_guest` still walk up the DAG. Why ender stays over
capacity (perhaps the newly watched `~/Downloads`, or 3.7 GB of orphaned
overlays in `work/`) wasn't looked into. Many short connections from
192.168.1.2 to port 4011 that never show as members. Theseus needs its
repo's search bits back and a restart; a guest reaching another user's
machine by name, and dropping the shell entry when `shell = true` goes,
aren't done.

**Then adoption, revoking, a journal and tunnels** (same session). Theseus
refused every shell: it joined before grants and never learned the mesh had
them. A member with no grants now takes up the ones a member offers if its
own user founded them (guard: `a_member_from_before_grants_takes_up_those_its_user_founded`).
Revoking a device left it a machine with plaintext access, since another
device had granted it /mesh/machine; revoking now takes that and /mesh/client
away too (guard: the mesh `revoke` scenario checks it's shut out), 0.3.1.
The `forget` scenario's loose grep took the new hosts column's "-" for an
away node; it checks the state column now. The user asked for a journal
("once every commit or two … It's ok if not"): `agents/primary/journal.md`.
Then tunnels, "just start with localhost ports": `tunnel = true`,
`hk tunnel <machine> <port> [--here <port>]`, given by `/serve/tunnel`, built
into the shell's server as a second kind of session (0.3.2). The auto-mode
classifier refused `podman rm -f` on kept containers; the user removed them.

**Open.** Every machine needs 0.3.2, a `tunnel` serve entry where wanted,
and `hk device grant /serve/tunnel <device>`. What else revoking misses (a
serve claim naming a revoked node?). Tunnels to other hosts, grants per
port. PAM sessions are next.
