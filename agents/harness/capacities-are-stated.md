---
name: capacities-are-stated
description: "holokeep: every volume, the default one included, states a capacity (bytes or a share like \"50%\"); a volume without one takes no copies; never guess with df"
kind: decision
date: 2026-11-30
status: current
links: [copies-are-a-balance, bits-and-access]
modified: 2026-11-30
metadata:
  type: project
---

**Decision.** Capacities are stated, never guessed:
`[volume.<name>] capacity`. A volume without one takes no copies, with a
warning, and `hk node run` refuses to start with none loaded. The repo's
database and shards are one volume, `[volume.default]`, made with the
repo but otherwise like any other ("no exceptions is the most honest, so
there can't really be a main volume"). A repo with no `config.toml` is
given one (`"50%"`) if the directory is this account's; an existing file
is never rewritten.

A capacity can be a share of the room on the volume's filesystem
(`"50%"`), the room being what's kept there plus what's free, measured
once a minute. Shares on one filesystem add up to at most 100%.

**Why.** A live `df` for an unset capacity was offered and turned down:
it fills the disk till free is about a tenth of what's kept, chasing its
own writes, and it's a guess again. A share doesn't chase: each byte
kept is one less free.

**Replaced.** The fill of stored + free for a node with no capacity
(the user's first choice, 2026-11-28). `[node] capacity` and `target`
still read as the default volume's, with a warning.
