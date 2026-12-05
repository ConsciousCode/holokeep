---
name: user-named-by-inception
description: "a user is to be named by the hash of their inception (first key and hidden next-key commitment), not their root key, by a one-time migration; witnesses rejected; the next key committed by hidden name (sha2-256), its kind fixed by the encoding"
kind: decision
date: 2026-12-05
status: accepted
supersedes: []
links: [root-rotation-by-pre-rotation, users-and-devices, fewer-moving-parts]
from: 2026-12-01-trim-scans
metadata:
  type: project
---

**Decision.** Close the gap that a copy of the root key can fork its
sign chain from before the commitment and commit to a key of its own
under the same name, by naming a user as KERI does: the hash of their
inception event, which holds the first key and the commitment to the
next. A rival inception is another name, so no witnesses are needed.
The current root key stays the first key and signs the inception, so
device certificates and what devices signed keep counting; what *names*
the user (root anchor, views, grants including each mesh's first, `for`
fields, accounts, superblocks, tickets, backups) moves once.

The next key is committed by its hidden name, the sha2-256 of its
protobuf-encoded public key (libp2p's form for long keys), so it's seen
by no one until used and its kind is fixed by the encoding. Done in
0.4.1, replacing 0.4.0's plain-key commitment, which no repo but a test
fixture ever held.

**Why.** The user, on witnesses: "it seems like it would tie us to the
possibility of sybil attacks just to avoid a single migration (as I'm
the only one running holokeep right now), and it wouldn't work well for
meshes with only a few computers". On the hidden commitment, after
reports of AI-assisted cryptanalysis and a non-public weakness said to
touch P-256: hiding the next key is what lets a rotation escape a broken
kind of key. The user answered "1. yes 2. migration", having not run
`hk device recovery` and having one mesh, "so no one to be confused that
my id changed".

**How to apply.** The migration is next, before rotation: separate the
user's name from the key that signs for them now, everywhere
authorization is worked out, then move what names the user. Do it while
there's one user; it only gets dearer.
