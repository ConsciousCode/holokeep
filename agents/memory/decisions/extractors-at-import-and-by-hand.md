---
name: extractors-at-import-and-by-hand
description: "Extractors (0.18.6), WASM programs saying what's in a file as `hk.<table>.<name>` attributes: run as files come in by `.souprules` `extract=`, and by hand with `hk extract` over paths `find` picks, never as a pass over the whole hoard"
kind: decision
date: 2026-12-21
status: accepted
links: [chunkers-first, fewer-moving-parts]
metadata:
  type: project
---

The user, on how extractors run: "There should be a command to run them on
an existing file, but a full hoard pass seems like it'd be overkill when you
could just do `find`. They should also run at import".

So:

- **At import**, by a rule: `*.jpg extract=exif` (a list, `extract=a,b`;
  `extract=none` below one that names some). The mount and watched folders
  both, through `Importer::add_path_by`, with the rules' `Settings`.
- **By hand**, `hk extract <name> <path|cid>...`, so `find ... -exec hk
  extract exif {} +` picks the files. No command walks the hoard.

How it's shaped, and why:

- `gives = "attrs"`: `open()` 0 or 1, then `attrs()` gives TOML. Each name
  must be under a table, `hk.` is put before it (`hk.exif.taken`), so a
  program can't say `hk.mtime` or `hk.chunker`. Fractions, times and
  booleans become text, as `Value` has no others; lists are refused.
- Worked-out attributes (no time), said of the file's root, the contents:
  any machine reading the same bytes says the same.
- `Importer::programs` (`Programs`) holds the chunker, the extractors and
  all that's been worked out; `Catalog::say` writes it, `hk.chunker`
  included. Folded from `Cut`, which held only the chunker's.
- `BlockSink::program(folder, name)` resolves either kind by the soup's
  `chunkers/` or `extractors/`; one missing is warned of once and goes
  without.
- First programs: `exif` (kamadak-exif) and `audio` (lofty: ID3, Vorbis,
  MP4 and more, not only ID3 as first said).

**Left:** hexchat logs want splitting into many messages, which is no
attribute of one file: the entries and outside-sources side. `hk add` takes
no `-x` yet.
