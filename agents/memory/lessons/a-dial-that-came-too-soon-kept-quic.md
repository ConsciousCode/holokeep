---
name: a-dial-that-came-too-soon-kept-quic
description: Members on one network stayed on QUIC for good when one was dialled before it listened over TCP, as nothing dialled a connected member again; and abandoned parallel dials look like disconnects at the listener
metadata:
  type: lesson
---

The mesh scenario `quic` failed about 1 run in 3 (and on 0.23.14 too)
with "one and two connected over TCP". Their peers said `connected over
QUIC`, and no TCP connection at all, for the whole minute. A node starts
listening over QUIC before TCP; dialled in that gap, the TCP dial is
refused and the QUIC one a second later goes through. `drop_quic_near`
drops QUIC only once TCP connects, and nothing dials a connected member
again, so it stayed. Since 0.23.17 `dial_members` dials such a member
at its TCP addresses, as it does one reached only through a relay.
Guard: `near_by_quic_alone_is_dialled_over_tcp` (fails without).

The same scenario's "parcels isn't connected over QUIC any more" was
something else, found by logging every connection opened and closed:
libp2p dials a member at every address at once and keeps the first
through, and a QUIC dial it gives up on has already finished its
handshake at the listener, which then sees it closed by the peer (code
0). If that was the listener's only connection at the moment, it logs a
disconnect and connects again. The scenario waits now, and 0.23.18 dials
a member first where it was last reached, alone, everywhere only if that
hasn't connected by its next dial. Guard:
`a_member_is_dialled_where_it_was_last_reached_first`.

The lesson: a one-off check of connection state after something busy
catches transients, so wait for the state, and log opens and closes
(with how many are left) before guessing why one went.
