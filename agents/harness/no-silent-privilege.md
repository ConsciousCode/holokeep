---
name: no-silent-privilege
description: "no privilege escalation without the user's explicit say: no docker group, no scripted sudo doing real work; sudo -n true as a probe is fine"
kind: decision
date: 2026-11-06
status: current
links: []
modified: 2026-11-06
metadata:
  type: feedback
---

**Decision.** No privilege escalation without the user's explicit say: a
script run without sudo must never be able to gain root. So no docker
group (rootless Podman instead), no non-interactive sudo doing real
work. Tests that need sudo are a bad smell.

**Why.** The user: "I don't want to run a script without sudo and it's
able to root my computer." It limits the blast radius, including from
themselves.

**How to apply.** Judge by whether something gains or relies on standing
root, not by whether the word sudo appears. `sudo -n true` as a probe is
fine (the user corrected a stricter reading).
