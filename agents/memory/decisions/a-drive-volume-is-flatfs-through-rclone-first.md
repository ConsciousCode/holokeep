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

About 1.2 s a file, one at a time, is hk's bound: parallel copies and fetches
would give some 8x, packs some 2x more on uploads and far fewer Drive files.
Packs, if built, are named by their contents, list their blocks at their
end, are repacked by rendezvous among the machines that open the volume, and
old ones go after a grace period (no compare-and-swap on such storage).
