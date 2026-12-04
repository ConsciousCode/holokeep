---
name: users-map-to-local-uids
description: "how a mesh user is mapped to a uid on each machine: accounts first, then config.toml's [[user]] entries; nobody when there's none or it's ambiguous; root only by root's own config; no shell as nobody"
kind: decision
date: 2026-12-03
status: accepted
links: [users-and-devices, no-silent-privilege, what-is-public]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** A mesh user (its root key, or its device key before a mesh)
acts on a machine as one of that machine's users, decided per machine:

- **Source**: an account here whose user it is and whose uid is a real
  user of the host (in passwd), then `[[user]]` entries in `config.toml`
  (`key` the user's key, `as` a login name or uid), which add to or
  override what accounts say. The user picked "accounts, then config".
- **No uid**: nobody (passwd's `nobody`, else 65534). The user: "nobody
  is a good default for no uid".
- **Several uids** for one user: nobody, with a warning, till a
  `[[user]]` entry picks one: ambiguity fails closed.
- **Root**: never from accounts; only from a `[[user]]` entry in a repo
  root owns, as `/root/.ssh/authorized_keys` ([[no-silent-privilege]]).
- **Internal accounts** (vaults, friends' vaults, accounts served with a
  made-up uid) keep their holokeep account for data but are no user of
  the host, so they act as nobody on it.
- **Shells**: none as nobody. Nobody is shared by every unmapped user
  and by system daemons, so their shells could reach each other's
  processes; files and 9P map to nobody, a shell needs a real uid.

**Why.** Remote shells and tunnels (Servers' slice 4) need "as which
local uid", and served anchors pass `n_uname` none today even for the
user's own machines. The mapping is the small core of users that both
need; DIDs, ACL inheritance and global permissions wait till shells and
shared anchors show which are wanted.

**How to apply.** Ask the mapping, never a message, which uid someone
is; a uid from it of 0 means root's config said so. Don't let an account
row alone grant root, and don't hand a nobody shell out.
