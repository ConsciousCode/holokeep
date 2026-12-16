---
name: quic-proves-the-swarm-key
description: "members speak QUIC beside TCP; each end proves it has the swarm key on the first stream, the dialler first, and a stranger learning a node's peer ID is accepted; near by, TCP is kept over QUIC"
kind: decision
date: 2026-12-16
status: current
links: [what-is-public]
metadata:
  type: project
---

`pnet` encrypts a stream, so it can't go under QUIC. `src/net/quic.rs` has
each end prove the swarm key instead: an HMAC over which end it is, 32
random bytes and both peer IDs, the dialler first, so a stranger who dials
hears nothing of ours. QUIC's own handshake still tells it the peer ID.
The user: "I think a node's peer ID should be fine since it's a public key,
the only problem I see is being able to identify them and their activity
but ehhh".

On a network of one's own TCP is kept: QUIC's dialled a second later, and
dropped if both connect, since a node's loop, when busy, answers no UDP and
the socket's buffer is small, where the kernel goes on taking TCP.

**Why:** Navi alters what's uploaded from home, which ends a TCP connection
and which QUIC sends again.

**How to apply:** nothing may be sent by whoever's dialled before it's
checked the proof. Both peer IDs stay in it, or a proof can be passed on.
