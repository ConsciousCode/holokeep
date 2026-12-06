---
name: a-new-name-no-member-could-place
description: "a machine that renamed its user stalled the mesh, as members yet to hear the first event couldn't place the new name; rehearse identity changes on throwaway nodes from the old build"
kind: lesson
date: 2026-12-05
status: current
guard: none automated; `heard_hosts` and `tell_hosts` in src/net/node.rs say why both lines are there
links: [user-named-by-inception, grants-arrive-late, a-keep-that-never-arrived]
metadata:
  type: feedback
---

**What happened.** In 0.5.0's first cut, `hk device recovery` renamed
the user on one machine, and nothing flowed between it and the other
member again, not even the first event that would have let the other
take the name up. The renamed machine told members it hosted user N;
the other knew only K, its root key, and had no first event mapping K
to N, so it counted the machine as hosting no one of its own and asked
it nothing. The renamed machine, mapping K to N in its grants, likewise
didn't count the other's "hosting K" as its own user. A chicken and an
egg: the mapping could only come from the side it was needed to trust.

**How it showed.** Not in 650 unit tests nor the mesh suite, which make
users named by a first event from the start. A rehearsal did: two
throwaway nodes meshed on the installed 0.4.1, then restarted on the new
build, `hk device recovery` on one, and `hk whoami` on the other still
the old key after 150 s, its claim counts frozen.

**The fix.** A machine of a named user tells members it hosts them by
their root keys too, and a machine hearing a root key counts it as the
user it stands for. The other machine took the name up within 15 s, and
the claims matched on both.

**The guard.** None automated, since no build makes key-named users now.
For any change to who a user or machine *is*, rehearse it the same way:
the old build makes the state, the new build changes it, and a second
member has to follow.
