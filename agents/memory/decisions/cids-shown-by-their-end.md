---
name: cids-shown-by-their-end
description: "listings at a terminal show a CID's last 12 characters, bare, and any command takes them back; full when piped, stored or sent; identity CIDs but anchors have no short name (2026-12-17)"
metadata:
  type: decision
---

`hk`'s listings wrapped on the user's 120 columns. They asked for something
shorter: "64 bits should be well enough for local collision resistance, maybe
11 chars of base64 + 1 char multibase? Or compute it more dynamically as in
git abbreviation". Offered the last 12 characters of the CID as written: "I
guess the low entropy of the last character isn't that much of an issue, and
gaining end of line grep is a good plus [...] Or just leave it. Yes go ahead
and build that, these are meant to be local to the machine so anything
outgoing would need to resolve to the full CID". Since 0.12.8,
`src/store/short.rs`.

**Why:** the start is the same for all CIDs of a kind, 21 characters of it for
anchors; a base64 form couldn't be found in a full CID. A fixed length keeps
columns lined up and the same name on every machine. No mark in front: a path
comes first, and by chance a file's name matches nothing known.

**What a change could break:** identity CIDs end in contents. On ender 206,684
blocks and anchors ended in the same bytes as something else known, nearly
always a claim about them, and a user's views all end in their key. So those
are shown in full, and left out when looking a name up. Counting only sha2-256
hashes had missed this: 8 characters looked enough for everything.

**How to apply:** a new listing prints CIDs through `brief` and times through
`when`, and takes them as `Named`. What's the whole answer to a command, or
signed, stored or sent, is in full.
