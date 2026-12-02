---
name: seen-at-a-port-proves-nothing
description: "reachability is AutoNAT's dial-back"
kind: lesson
date: 2026-11-26
status: current
guard: AutoNAT's dial-back
links: []
modified: 2026-11-26
metadata:
  type: feedback
---

**What happened.** Being seen by peers at the port you listen on proves
nothing about being reachable: hk dials out from that port, and a
firewall or NAT lets the answers back in.

**The rule.** Reachability is AutoNAT's dial-back, nothing else.
