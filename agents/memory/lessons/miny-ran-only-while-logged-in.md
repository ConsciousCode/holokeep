---
name: miny-ran-only-while-logged-in
description: "miny's node, the mesh's relay, ran only while someone was logged in there (9% of 12-14, 3% of 12-15), as lingering was off, and its disconnects were put down to altered packets; each login to look at it started it"
kind: lesson
date: 2026-12-16
status: current
guard: "none in code; the wiki's relay setup says `loginctl enable-linger`"
links: [miny-is-fair-game]
metadata:
  type: feedback
---

systemd stops a user's services when their last session ends, unless
lingering's on for them. It was on at ender and theseus and not at miny.
Each time a session logged in to look, the node started, so it was always
seen running.

**Why:** two causes gave the same sign, "miny disconnected", and the first
found was taken for all of it. The start time in the log, the moment of the
login, was there to read each time.

**How to apply:** asked why a node's away, look first at when its service
started and stopped (`journalctl --user -u holokeep | grep systemd`), and
at `loginctl show-user <user> -p Linger`.
