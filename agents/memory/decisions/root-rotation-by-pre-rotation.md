---
name: root-rotation-by-pre-rotation
description: "how the root key will rotate (commitment done; fork rule settled by user-named-by-inception): the user named by their first root key forever; KERI pre-rotation, the next key committed by hash and sealed under a recovery code (friends later); the old root's signatures count up to a named cutoff, nothing re-signed; the passphrase change is separate and done"
kind: decision
date: 2026-12-05
status: accepted
links: [users-and-devices, judged-once-at-connect, no-silent-privilege]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** A new passphrase protects against the passphrase leaking
from now on, not against a sealed root someone already holds. That needs
a new root key, done the way KERI does it:

- **Name.** A user stays named by their first root key forever. Grants,
  the root anchor (derived from it) and accounts keep that name; the key
  that speaks for them now is found by following rotations.
- **Pre-rotation.** Each root key commits, in a claim it signs, to the
  hash of the next. A rotation counts only if that next key signs it. A
  thief with the current root can sign, but can't rotate.
- **Where the next key lives.** Sealed under a recovery code, not the
  passphrase: random, ~128 bits, shown once, kept off the machines. The
  user: "I would lean more toward recovery code for now since I don't
  have any actual friends to test with, but both would be ideal."
  Friends holding shares come later, any k of n, k a statement of whom
  you'd trust together. Colluding friends are inside the threat model
  (friends get least power), so a share is never usable alone.
- **What still counts.** A rotation names the last old-root signature it
  trusts, as `hk device revoke --until` does; device certificates before
  it stand, so nothing is signed again. No global causal DAG: the root's
  own sign chain and grants' `prev` already carry the order needed.
- **Commit early.** The commitment to the next key is one small claim;
  the earlier in the root's chain, the safer a later rotation.

**Why.** The user asked how rotation could avoid a thief invalidating
the mesh's key and avoid re-signing everything; KERI answers both. The
user: "KERI sounds like a fantastic option". Rotation is about keys, not
data: what counts rests on signatures, not on reach from the root
anchor, so no super-root is needed (the user had wondered).

**How to apply.** The passphrase change (0.3.4, `hk device passphrase`)
retires old seals: a seal every keep of which a counting tomb retracts.
The commitment is done (0.4.0, `hk device recovery`): a `next` claim the
root signs, naming the key itself, not its hash, since the sealed block
names it in the clear anyway (bound to it). Once only; a tomb doesn't
withdraw it; revoking keeps its seal as it keeps the sealed root.

**Settled by [[user-named-by-inception]]** (no witnesses; a one-time
migration to a name that's the inception's hash; the commitment by
hidden name). What was open: a copy of the root can fork its
chain from before the commitment and commit to a key of its own. Our
identifier is the root key, not a hash of an inception event as KERI's
is, so the first commitment can't be told from a rival by the claims
alone. Proposed: devices as KERI's witnesses, each signing the first
commitment it hears of and never another; the one the most devices
certified before the fork signed counts. The user rejected it.
