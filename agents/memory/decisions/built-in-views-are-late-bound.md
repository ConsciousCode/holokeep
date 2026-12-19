---
name: built-in-views-are-late-bound
description: "`hk view` links a view as a symlink, `/cid/<cid>@zip` or `/anchors/<anchor>@zip`; a built-in view's name is each node's own to look up, and one whose code comes from the soup is to be linked by its CID (the user, 2026-12-19)"
kind: decision
date: 2026-12-19
status: current
links: [views-are-asked-for-by-name, views-start-with-unixfs, wasm-compiled-once]
metadata:
  type: project
---

The user: "What's interesting about `@zip` embedded within unixfs is it's late-bound
relative to the node, so `zip` resolves to whatever the node has loaded under that name. I
think that should be fine for now, but it presents potential issues with interface changes
- ah, then you mention only storing with the full CID. Rust native views would use the
late binding model then."

- **Native views by name, WASM ones by CID**, `/cid/<file>@<view's CID>`: a name may
  change or differ between machines. Not built: `view::linked` takes any name after the
  `@`, and links only to the file, so a view's own CID must be made a link too.
- **What it's of is a link whatever the name says**, so a node whose `hk` lacks the view
  keeps and copies the file still. `links::links` gives it for `/cid/`; an anchor's is
  indexed as a mount point's is (`store::followed`).
- **Listing doesn't open it**: a folder with a linked view is listed without reading the
  zip, so one of an anchor that's no longer a zip is only found out when it's opened.
- Before views run code from the soup: opening someone else's folder would run theirs, so
  it's to get the file's bytes only, with limits on time and memory.
- `name@/` goes on suggesting by first bytes: "I guess there's no harm in it, it's a read
  operation anyway."
- No migration finds links an older build took in, as it would read the whole of
  `unixfs_nodes` on each machine once; `hk repo reindex` does.
- **`tar` goes through gzip by itself** (0.15.7, my choice, told to the user): nearly every
  tar is gzipped, `tar xf` does the same, and one link then says it all, as a target names
  one view. `gzip` alone is there for whoever wants the tar as a file.
- **A view needn't give a directory**: gzip's is a file, whose size is known only once it's
  inflated whole, so listing a folder with one linked doesn't ask for it
  (`Inside::is_file`, `placed_as`'s `listed`). WASM's interface needs that case too.
