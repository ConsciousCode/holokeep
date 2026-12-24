---
name: a-node-replaced-under-a-thread
description: "A node that starts alone is replaced on joining a mesh, losing what the daemon set on it (the online set a thread held, the repo); the standing-job thread held the online-peer set of the node the daemon started with; a node that starts alone is replaced on joining a mesh, so the thread never heard of a peer and ran jobs another machine was said to run. Flaky only by which machine ranked first"
kind: lesson
date: 2026-12-22
links: [standing-jobs-stand-in-the-soup, a-machine-has-two-keys, members-dialling-at-once]
metadata:
  type: project
---

`daemon::join_now` does `*node = joined` when a node that started alone
(mesh `one`, or any machine joining while it runs) joins a mesh. The job
thread had been handed `node.online()` at start: the old node's set, which
nothing filled again. So `one` counted only itself as up, and ran the job
whenever `two` ranked first by rendezvous. The `standing` scenario failed
about one run in six.

Two guesses missed first: that `on_connected` returned early before adding
the peer (moved the insert up anyway; harmless), and that the thread's
long-lived catalog was stale (it had been, once, for another reason; it now
opens afresh each look). What found it was logging the candidates the thread
chose among (`standing job walk is run here, of …`), which showed `one`'s
list never grew, then asking what could differ between the thread and a
command run on the same machine.

**Guard:** `Node::succeed` (was `take_online`), called in `join_now`; the
mesh scenario `standing` (looped 8 times clean after); unit test
`a_node_taking_over_keeps_what_was_told_of_the_one_before`.

**Again, 2026-12-23:** the joined node never got `set_repo` either, so it
served no anchors, and would have answered no forwarded asks, until a
restart. Found by reading `join_now` while adding asks, not by a test. Now
`succeed` carries the repo too. Anything the daemon sets on a node once, at
start, belongs in `succeed`. **General:** whatever a thread is
handed from the node, the node can be swapped under it; share it from the
daemon, or hand it over on the swap.
