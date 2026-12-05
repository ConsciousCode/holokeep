---
name: serve-grants-by-root
description: "what acts as a machine (the shell, then tunnels) needs /serve/<service> given to the asking device by its user's root key itself; nothing a device signs gives it; closed until given"
kind: decision
date: 2026-12-04
status: accepted
links: [machine-anchors, shell-served-by-the-node, users-and-devices, no-silent-privilege]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** A device opens a shell on the user's machines only if the
user's **root key** signed a grant `on` the user's own key giving that
device `/serve/shell` (or `/serve`, every such service). Grants a device
signs as the user count for nothing in this scope. There's no delegation,
removal wins, and the device holds nothing until it's given (closed).
Tunnels come next as `/serve/tunnel`, under the same rule.

**Why, in the user's words.**
- Against config on each machine: "Config is definitely the safe option,
  but it isn't scaleable. ssh is already a hassle … what happens if I
  have dozens of devices?" Also: "a user can't opt out of giving shells
  in their name, and this sets a precedent for any other big protocol."
- They suggested devices sign "this machine is allowed to open shells",
  relying on revocation. Refused because every device signs as the user,
  so a stolen one grants itself a shell before anyone notices. The user:
  "it still allows narrow privilege escalation even if it can be revoked
  later."
- On the root key: "it makes a good precedent for heavy access control
  which needs explicit user permission … a very direct encoding of
  intent, 'I permit this machine to open shells on my behalf'."
- Closed by default: "it's fair to keep it closed, it adds a bit to the
  ceremony of adding a device but it's better to keep permissions
  opt-in."

**How it's built.** `grants::State::serves` (judged from the grants whose
signing keys include the root key; `Signed.keys`), `Catalog::grant_devices`,
`hk device grant` and `hk node invite --grant`, and `EPERM` from the serving
node, so `hk shell` can name the fix. Only services that act as the machine
are gated. Ordinary 9P services keep the anchor's grants, since a device
could write the anchor anyway. The shell must be named `shell` in the
config so its grant and its name agree. 0.3.0, because older builds don't
check the grant.
