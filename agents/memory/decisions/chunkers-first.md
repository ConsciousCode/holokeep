---
name: chunkers-first
description: "WASM importing began as chunkers (0.18.3): programs saying where `hk add -s <name>` cuts a file into leaves (tar, zip, fastcdc), chosen over extractors and outside sources; why, and what's left: rules, the mount, watching"
kind: decision
date: 2026-12-20
status: accepted
links: [wasm-compiled-once, few-views-built-in, copies-are-a-balance]
metadata:
  type: project
---

After views, the user wanted "the wasm importers". Offered three readings of
"importer": where to cut a file (chunkers), what a file says of itself
(extractors: EXIF, ID3, a PDF's title, as attributes and tags), and pulling from
outside (feeds, websites, BitTorrent). The user: "The tar idea is a really cool
option, CDC [...] I forgot about #2 but we do need to do that eventually, #1
seems the most pertinent. #3 is closer to what I was thinking, but the
motivating example was IRC importing which is `~/.config/hexchat/logs`. I would
prioritize #1 though".

**Why chunkers first.** They're what decides CIDs, which is what importing is
in the order views, importing, jobs ([[wasm-compiled-once]]); and they're
the safest program that does: it only says where, `hk` reads the bytes, so a
wrong one costs sharing, never a wrong file.

**How (0.18.3).** A program with `gives = "cuts"` in its `hk-view` section,
in the soup's `chunkers/`, or by CID: `hk add -s tar`. Between its cuts, every
1 MiB from each cut, so a file in a tar has the leaves Kubo gives it alone.
Files under 16 KiB in an archive aren't cut around. The root says
`hk.chunker = <program CID>`. Kubo's layout stays the default.

**Left, for next:**
- `.souprules` naming a chunker (`*.tar chunker=tar`), for the mount and
  watched folders: `Settings` is `Copy`, and the watch rebuilds its importer
  (`store.rs`, `watch`), so both need the program carried through.
- A file saved again through the mount keeping the chunker it was cut by.
- Extractors (#2), then outside sources (#3) as jobs. For hexchat's logs,
  `hk watch add ~/.config/hexchat/logs` imports them as they grow already;
  reading them as messages is the extractor and entries side.
