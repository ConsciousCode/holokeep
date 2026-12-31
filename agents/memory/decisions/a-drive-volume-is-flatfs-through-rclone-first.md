---
name: a-drive-volume-is-flatfs-through-rclone-first
description: "Google Drive (the user's 5 TB) is reached as a shared flatfs volume through an rclone crypt mount before any native store: no per-node ownership, shard stamps for catch-up, dissolved claims filed by hash; measured 2026-12-26 at 0.72 MB/s up and 0.87 down, one block at a time, against 5.7 and 13 MB/s for rclone with 8 in flight, so parallel transfers come before packs"
kind: decision
date: 2026-12-26
status: accepted
links: [copies-are-a-balance, fewer-moving-parts, what-is-public]
metadata:
  type: project
---

The user, 2026-12-25, on why: "It would probably help a lot with 'missing'
blocks, since everything would want to get stored there with so much extra
space", and on rclone: "might be valuable in its own right just having
defacto support for all its storage options". And against owners: "I'm
cautious against any model which entails per-node ownership because that's
begging for uncollectable garbage or slippage between nodes."

So far (0.22.12 to 0.22.14): a flatfs volume on an rclone mount, which every
machine mounting the remote opens as one shared volume (`k_volume` counts it
once, `k_node` once per machine). Nothing is owned: writers rewrite
`.stamps/<shard>` (Drive keeps folder mtimes), blocks are renamed into place
(no hard links), dissolved claims are filed in `.identity` by their SHA-256
and read back by their identity CID. `scripts/rclone-volume.sh` checks it,
locally or on a remote. Setup rule: add it on one machine, the others once
its `VOLUME` shows through their mount. Restore needs the rclone crypt
password too (rclone's one key, not per-block keys as a cryptree would).

Measured on miny, 2026-12-26, `holokeep-crypt:` over the user's Drive:

| | up | down |
|---|---|---|
| hk through the mount, a block at a time (100 MB, 103 blocks) | 0.72 MB/s | 0.87 MB/s |
| rclone, 100 files of 1 MiB, 8 in flight | 5.7 MB/s | 13 MB/s |
| rclone, one file of 100 MiB | 11.8 MB/s | 20 MB/s |

An strace of a 20 MB copy (25 blocks) the same day said where a block's time
goes. That 100 MB run had a fresh volume, so it mostly measured making shard
folders:

- `mkdir` of a new shard folder: about 0.6 s, as rclone makes it on Drive
  before answering, one at a time even with 16 asked at once (making all
  1024 took some 10 minutes). Once per shard per volume.
- A lookup in the shard folder whose listing is older than
  `--dir-cache-time` (5 s): 0.15 to 0.19 s, paid at the first rename
  (`renameat2` with no-overwrite, which rclone refuses with EINVAL), so
  nearly every block. It should grow with a shard's files, as a listing
  of 1000 is a page from Drive (not measured).
- `fsync` of the file and the folder: nothing, rclone doesn't wait on them.
- The rest, about 0.1 s.

With all 1024 shards made: 0.29 s a block, so about 3.4 MB/s one at a time.
A repo whose catalog has never seen the volume lists each shard folder as
it opens (about 0.19 s each, 3.5 minutes for 1024), and after that stats
each shard and stamp (2.5 s).

What's left is lookups: parallel copies and fetches (other shards, other
folders) and a longer `--dir-cache-time` would cut them, the latter only
with rclone's change polling working, which fails on this remote with a
403 about `restrictToMyDrive` (an app-data-folder remote). Packs would
still give fewer Drive files.

Since 0.22.15 a copy writes 8 blocks at once, and since 0.22.16 each is
written first in its own shard, not `.temp`, where rclone made them wait
on each other. With every shard made, 100 MB into the mount: 13.3 s,
against 26 to 40 s for 0.22.14. On a fresh volume, 92 s against 113 s,
as rclone makes new folders one at a time. Making all 1024 at setup
wasn't taken up: it costs the same (some 13 minutes on Drive, made one at
a time whoever asks), all at `hk volume add` instead of spread over the
first blocks.
Packs, if built, are named by their contents, list their blocks at their
end, are repacked by rendezvous among the machines that open the volume, and
old ones go after a grace period (no compare-and-swap on such storage).

**2026-12-31: `--dir-cache-time 1h` on miny, as a stopgap.** With 5 s, the
volume's top folder (1,026 entries) and `.stamps` (1,024) were listed from
Drive again every few seconds, and everything under them waited: up to
5.3 s for a `stat`, 13 s for an upload of a few bytes, 24 minutes for a
node to start. With 1 h: 21 to 60 ms, 0.35 s median, 18 s. Safe while
miny's the only machine with the volume. The user, on that: "I would
consider it a temporary fix because part of the benefit of these shared
drives is that access isn't bottlenecked by a single owning node. Then
again, that just means they might not see a block pushed by another node,
which isn't exactly a failure... and could even be mitigated by those nodes
talking to each other." Alternatives they raised: two levels of 32 shard
folders (and more shards, for fewer files each); the `drive` scope in
place of app data, so rclone's change polling works.

**2026-12-31: `drive.file` polls.** The user made a `drive.file` remote
(`holokeep-scratch`, crypt `holokeep-scratch-remote`; its config still says
`root_folder_id = appDataFolder`, overridden in the test with
`RCLONE_DRIVE_ROOT_FOLDER_ID=`). In an ordinary folder there's no 403, and a
mount with `--dir-cache-time 1h --poll-interval 10s` saw a file another
rclone process wrote 20 s later. (`rclone test changenotify` alone showed
nothing, as it hasn't listed the folders to map changes to paths.) So a
`drive.file` volume can be shared with long listing caches. `drive.file`
goes by OAuth client, not token: every machine authorised with the same
client ID sees the same files, so none becomes a gateway (not yet tried
with a second token). App data can't be moved out server-side, so the
volume would be rebuilt there, which is the time for two levels of shards.

**2026-12-31: two levels, for the rebuilt volume.** The user removed
`root_folder_id` from `holokeep-scratch` and, asked whether to design the
new layout: "Yes design that layout and move to two levels". 0.24.0 nests
the shards of any directory made since, `AB` in `A/B`, with each stamp beside
its shard, `A/.B.stamp`, said by `SHARDING`; directories made before stay
flat, so the current Drive volume and every repo's own `shards` keep working
as they are. The way over is a new volume on the `drive.file` remote beside
the old one, copied to, then the old one retired; not renaming `holokeep:`.
