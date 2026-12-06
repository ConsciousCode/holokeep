---
name: user-named-by-inception
description: "a user is named by the hash of their first event (a `user` claim: first root key and hidden next-key commitment), not their root key; witnesses rejected; root keys stand for their user, so the 0.5.0 migration moved nothing"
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
device certificates and what devices signed keep counting. The plan was
to move what *names* the user once; as built, nothing moves (below).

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

**How to apply.** Done in 0.5.0, by naming rather than moving: a root
key stands for the user whose first event it signed wherever signers,
grant targets and `[[user]]` entries are judged, and the root anchor
comes from the first root key, so nothing that named the user by the
root key had to be signed again or copied. `hk device recovery` names
a key-named user once; each machine takes the name up when the first
event reaches it. A rotation will have to keep that rule: each root of
the user stands for them. A machine of a named user tells members it
hosts them by their root keys too, or members yet to hear the first
event can't place it and nothing flows: the rehearsal on two throwaway
nodes, from a 0.4.1 mesh, found this; the unit tests didn't.
