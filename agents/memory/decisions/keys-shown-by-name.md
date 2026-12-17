---
name: keys-shown-by-name
description: "listings at a terminal show a key's name for its peer ID; account keys are named <login>@<host>; revoked, shared and unnamed keys by the ID's end; names never grant anything (2026-12-17)"
metadata:
  type: decision
---

The user asked: "Would peer ids be worth substituting with their pet name?
Might require a bit of finaggling with signed keys, device vs machine keys,
etc". Proposed: name each account's own key `<login>@<hostname>` as a node
starts, show names in listings, keep full peer IDs for giving and taking
access. The user: "Right, that sounds like a good compromise". Since 0.12.9,
`machine::name_own` and `machine::Called`.

**Why `<login>@<hostname>`, not the hostname:** a name two keys share makes
`machines/` fall back to peer IDs, and an account's key and its machine's
are two keys. `Called::all` leaves out the machine's name beside
`<login>@<machine>`, as both sign what the account writes.

**What a change could break:** names are labels any of the user's devices
can set. A revoked key, or one sharing a name, is shown by the end of its ID
so it can't pass for another; nothing is let in by a name. Like short CIDs
([[cids-shown-by-their-end]]), only at a terminal: piped output is as it was.
