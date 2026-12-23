---
name: a-node-replaced-under-a-thread
description: "The standing-job thread held the online-peer set of the node the daemon started with; a node that starts alone is replaced on joining a mesh, so the thread never heard of a peer and ran jobs another machine was said to run. Flaky only by which machine ranked first"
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

**Guard:** `Node::take_online`, called in `join_now`; the mesh scenario
`standing` (looped 8 times clean after). **General:** whatever a thread is
handed from the node, the node can be swapped under it; share it from the
daemon, or hand it over on the swap.
