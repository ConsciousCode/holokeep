---
name: rotation-re-signs-and-duplicity-voids
description: "rotating the root: the new root re-signs, in one batch, what the old root signed up to the cutoff, and the old root stops signing; keys that name a user (every root they've had) are kept apart from the key that signs as their root now; two rotations from one event both void"
kind: decision
date: 2026-12-07
status: accepted, built in 0.7.0
supersedes: []
links: [root-rotation-by-pre-rotation, user-named-by-inception, fewer-moving-parts]
from: 2026-12-06-modes
metadata:
  type: project
---

**Decision.** Refines [[root-rotation-by-pre-rotation]]'s "what still
counts":

- **Re-signing.** A rotation's new root signs, in one batch, every claim
  the old root signed up to the cutoff (by default the latest of the old
  root's signatures the rotating machine knows; with `--until` if its
  chain has forked, as `hk device revoke`). The old root then signs as
  root no more, so what it signed after the cutoff has no authorized
  signer. Signatures are still judged only as "signed by a key the user
  authorized": no cutoff test in every query. Devices' signatures are
  untouched; a root signs little (the first event, certificates, grants).
- **Naming apart from signing.** Every root a user has had names them
  (grants, `[[user]]` entries, the root anchor, hosting); only the latest
  signs as root.
- **Duplicity.** Two rotations from the same event, each signed by the key
  committed to: neither counts, and the user stays on the old root, for
  good. Rotating again would be one more rival. A rescind or purge can't
  help: a rescind would be signed by the same key a thief has, a purge
  comes back from the other machines.
- **Passphrase.** Kept by default; `--new-passphrase` changes it too.

**Why.** On duplicity, the user: "you'd have to be very intentional to
double-rotate like that so I think it should be fine for now". Weighed
and set aside: a tie-breaker by the old root's signature ("couldn't they
just sign both?", the user), and smallest CID wins, which a thief with the
code wins by grinding timestamps, where neither-counts leaves the user a
veto over a thief's rotation. On re-signing: "That does seem to be the
model used by DID, with DID -> document (including valid keys).
Re-signing should be fine in this case".
