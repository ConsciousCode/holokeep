---
name: bittorrent-bridging
description: "proposed, nothing decided or built, very low priority: what bridging BitTorrent would run into (trackers find torrents not blocks, v1/v2 piece hashing, private trackers) and where one might start"
kind: decision
date: 2026-12-03
status: proposed
links: [what-is-public, public-pull-not-push, whole-file-cids]
from: 2026-12-03-bittorrent
modified: 2026-12-05
metadata:
  type: project
---

**Standing.** Nothing is decided or built; it's the "BitTorrent bridging"
line in the README's roadmap. The user: "this feature is really very far
down on my priority list but it's interesting to think about just as a
matter of bridging protocols". They remembered "some slight impedance
mismatch to do with the trackers and certain design differences" from
thinking about it on their own, unrecorded; what follows is Hale's
reading, not their recollection. Protocol details are from memory of the
BEPs, unchecked against them.

**Discovery (the likely mismatch).**
- A tracker or the BitTorrent DHT answers "who's in the swarm for this
  infohash?", never "who has this hash?". Infohash to files is easy; file
  to torrent works only if the link was recorded, probably as a claim.
- A tracker announce is a read and a write at once: getting peers lists
  you, with port and byte counts. That clashes with "fetched is served,
  never announced" ([[what-is-public]]). DHT lookups needn't announce, but
  peers connected to learn what's wanted.
- The nearest thing here, the delegated router, is only ever queried.
- `announce` mode maps onto seeding; `serve` mode barely maps.

**Data model.**
- v1 hashes fixed-size pieces (SHA-1) of the files laid end to end, so a
  piece can straddle files. Treat them as checks on byte ranges, not
  blocks, which also keeps SHA-1 out of the catalog; only the info
  dictionary need be a block.
- v2 (BEP 52) has a SHA-256 Merkle tree per file over 16 KiB leaves:
  leaves are ordinary raw blocks, inner nodes 64 bytes. A node doesn't say
  whether it's data or two child hashes, so reading needs the file length.
- Neither matches 1 MiB UnixFS leaves: a `Same` claim could join the
  layouts ([[whole-file-cids]]), both as ranges of one copy. All 16 KiB
  leaves are 65,536 entries a GiB, so perhaps store a higher layer and work
  the leaves out when asked.
- Most torrents are still v1 (an impression), so v2 only reaches little.

**Boundaries.**
- A private tracker's passkey is in the announce URL: it stays on the
  machine, never in a claim.
- A private torrent forbids DHT and peer exchange. Publicness is per
  block here, so: the private swarm grants nothing elsewhere, and being
  public never adds peers to it.
- Members seeding under one passkey may break a tracker's rules; one
  should speak for the mesh in a swarm.
- Have-bitmaps show which pieces are held: only torrents joined on purpose.

**Economics and network.** Choking could rank peers by Amino credit, with
leases and `cooperative` governing seeding ([[public-pull-not-push]]); no
ratio settings. It'd be a third network (its own DHT, wire protocol, µTP,
hole punching); libp2p relays don't help there.

**Where one might start.**
1. Import a `.torrent` against files already had: check, keep in place,
   record the link. No networking; tests the data model.
2. Make torrents from public data, the gateway a web seed (BEP 19), which
   needs a file-serving route beside raw blocks and CARs.
3. Join swarms to fetch, then to seed.

**Open.** What it's for: pulling the torrent world into the hoard (needs
v1 and swarm membership), or letting others download what's published
(steps 1 and 2 go far).
