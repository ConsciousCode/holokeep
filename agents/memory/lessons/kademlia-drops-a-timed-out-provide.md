---
name: kademlia-drops-a-timed-out-provide
description: "provide again at the next look"
kind: lesson
date: 2026-11-27
status: current
guard: none automatic; Amino provides again at its next look
links: []
modified: 2026-11-27
metadata:
  type: feedback
---

**What happened.** rust-libp2p's Kademlia drops a provide whose query
times out, with no record put anywhere. Queries stall on closest peers
that can't be dialled.

**The rule.** Never assume a provide landed. Amino provides again at the
next look.
