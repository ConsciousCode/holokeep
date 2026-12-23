---
name: standing-jobs-stand-in-the-soup
description: "Standing jobs (0.20.0) are files in the soup's jobs/ (<name>.job, dag-json), run by one machine: of those the file's pinned on, else of those holding it, the online one first by rendezvous on the name; not by holders of the inputs, which nodes can't agree on"
kind: decision
date: 2026-12-22
status: accepted
links: [standing-jobs-are-open-terms, pins-are-keeps-on-machines, homeostasis-over-hyperparameters, fewer-moving-parts]
metadata:
  type: project
---

The user, on where jobs run: "another option for where jobs run is a feature
that we skipped over, "pinning" files to a particular node ... maybe jobs could
be pinned and thus that node runs it (though it wouldn't be necessarily
exclusive...). Or perhaps, with no or non-exclusive pins they could be selected
by rendezvous hash based on which nodes hold it?" Then: "pins before jobs, that
gives us a simpler test case expanded to something more abstract".

I'd offered "rendezvous among the machines holding its inputs", and found it
can't be agreed on: a node knows who else holds only the blocks it holds
(sightings of blocks not held are dropped), so two nodes holding different
inputs would see different candidates. Asked, the user chose holders of the
job itself, the runner fetching what it lacks, and a pin to put a job near its
data. Asked where jobs stand, they chose files in `jobs/` over a claim kind.

So:
- `<soup>/jobs/<name>.job`, the standing job's IPLD in dag-json; `hk job add
  <file> …` writes it (refused outside a mount's `jobs/`); `rm` stops it; `hk job
  ls` says who runs each. `hk job rm` and `<repo>/standing/` are gone (none
  existed on ender).
- Runner: pinned keys (`Catalog::pinned_devices`, refusals counted, so all
  agree) if any, else keys ever the user's devices (`devices()`, so machines a
  device was split from count) sighted holding the file, plus this machine's
  node key if it holds it; filtered to `Catalog::mine` and peers connected
  (`Node::online`); first by sha256 of name and key. Ranked by node keys, as
  peers know each other. Pinned machines all away: nobody runs it. See
  [[a-machine-has-two-keys]].
- The job thread opens its catalog afresh each look (about 10 ms), as a
  command does: one kept open knew the account as it was before the first
  invite, and no root anchor's `jobs/`.
- A node that starts alone and joins a mesh is replaced by another
  (`daemon::join_now`); the new one takes over the shared `online` set
  (`Node::take_online`), or the job thread hears of no peer ever, counts only
  its own machine, and runs what another's said to. It failed the mesh only
  when `two` ranked first, about one run in six.
- Brief double runs while views differ are allowed: a job makes the same of
  the same, and `had` finds another machine's result once its derive claim and
  block arrive (the job thread's catalog fetches through the node).
- 0.20.0, a minor raise: an older build online and ranked first would be
  counted on to run a job it never reads.
