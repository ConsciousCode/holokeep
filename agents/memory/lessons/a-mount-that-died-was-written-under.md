---
name: a-mount-that-died-was-written-under
description: When rclone was OOM-killed on miny, the node kept writing blocks under the empty mount point, onto local disk, and rclone then refused to mount over the non-empty folder; a volume's own folder is now never made by a write
metadata:
  type: lesson
---

On 2026-12-31 at 17:08 the kernel's OOM killer killed miny's rclone
(375 MB peak; miny has 956 MB and no swap). The node had the Drive volume
open, and every write did `create_dir_all` of the shard's folder, which
made `~/drive/holokeep/<shard>` again on miny's own disk: 14 blocks and 14
stamps in 17 s. rclone's restarts first ran past systemd's 90 s start
limit (it replays its cache's uploads first), then from 17:22 refused, as
`~/drive` wasn't empty. The volume was down some 8 hours, found only when
`hk volume ls` said `detached`, and the node's startup warning spoke only
of a capacity for a volume not attached.

The recovery (the user agreed each step): stop holokeep, move the stray
folder aside to `~/drive-stray-2026-12-31`, give rclone-drive
`TimeoutStartSec=10min` and `GOMEMLIMIT=250MiB`, start it, copy in the 14
blocks after checking each name against its SHA-256, start holokeep.
`~/bin/mem-watch` (a user timer, every 5 min) logs memory to
`~/.cache/mem-watch.log`, for the user to decide on resizing miny.

**Guard:** `a_volume_whose_directory_is_gone_isnt_made_again` (0.24.1):
writes make folders within a volume but never its own, fail with
`VolumeGone`, warn once when it's gone and once when it's back; a node
starting says where an unattached volume was looked for.
