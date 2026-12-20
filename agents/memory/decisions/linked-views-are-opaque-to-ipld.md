---
name: linked-views-are-opaque-to-ipld
description: A linked view is a symlink, so other IPLD tools see no link in it - the user's worry, fine for now; when UnixFSv2 is worth designing, and views over DAGs put off till there's a use
metadata:
  type: project
---

The user, 2026-12-19: "beeeeg problem with modeling views as symlinks: there's no longer
IPLD-legible links. I don't think that's fatal for now but something to watch out for. When
would we want to design unixfsv2 to compensate?" And of views over DAGs rather than a file's
bytes: "I suppose we could put it off until there's a reason to have it."

`hk` follows them (`links::links`, `store::followed`), but Kubo pinning such a directory keeps
the symlink and not what it's of. So does anything else that only knows dag-pb.

Mine, told to them and not decided: UnixFSv2 waits for a second thing that needs it, such as
linked views other tools should follow, writing through views, or attributes and forks in a
directory. A `View {adl, target}` block could come before it and be carried in. A WASM view over
blocks mostly needs one more thing to import: a block by its CID.

**How to apply:** when a feature would put a link in text, or wants a field UnixFS lacks, count
it towards UnixFSv2 and say so to the user.

See [[views-are-asked-for-by-name]], [[built-in-views-are-late-bound]], [[wasm-view-interface]].
