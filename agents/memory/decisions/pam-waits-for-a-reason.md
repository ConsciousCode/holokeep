---
name: pam-waits-for-a-reason
description: "PAM sessions for hk shell are put off (2026-12-25): no node runs as root, and PAM only does anything for a root node; the reason to want it is proper user support for bubby's Ezra, which waits on memory closer to memoria; the design is written here for when it comes"
kind: decision
date: 2026-12-25
status: accepted
links: [no-silent-privilege, job-tags-are-unreviewed-till-looked-over]
metadata:
  type: project
---

The user, 2026-12-25: "Currently none of my nodes run as root (really only
makes sense with PAM anyway), main reason for PAM that I see is having
proper user support for ezra, though honestly Hermes Agent is pretty bad
with memories so it forgets what hk even is for the most part. Something
closer to memoria might be needed first before it really matters."

Why PAM does little without root: logind registers a session only for
root asking, and `pam_limits` can only lower limits as anyone else (as
`session required` it can fail the session outright). So the
`XDG_RUNTIME_DIR` stand-in in `shell::pty` stays for every node not run
as root, PAM or not.

The design, for when it's wanted (all for a root node):
- The node runs a copy of itself as a helper per shell, still root:
  `pam_systemd` moves whatever process opens the session into it, so the
  node mustn't open it itself (sshd forks per connection for the same
  reason). The helper opens the session, starts the shell as the user,
  waits, closes it.
- No PAM auth: hk's keys and grants decided who it is. `pam_acct_mgmt`
  (expired, locked, `/etc/nologin`), `pam_setcred`, `pam_open_session`,
  then `pam_getenvlist` into the shell's environment.
- A service file the user installs as root, `/etc/pam.d/hk-shell`, with
  the common account and session stacks; without it, shells start as now.
- libpam loaded with `dlopen` when the helper starts, so building needs no
  headers and the copied binary runs where there's no PAM.
- utmp and wtmp (`who`, `last`) later.
