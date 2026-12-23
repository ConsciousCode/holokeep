---
name: standing-jobs-are-open-terms
description: "Standing jobs (0.18.11): the first trigger, an anchor read changing, then time and arriving files (0.18.12) as inputs; open term, job and result as `+ a b`, `+ 1 2` and `3`; looked at every 2 s, stateless; a machine's own in `<repo>/standing/`; results kept only through anchors, the policy left open"
kind: decision
date: 2026-12-21
status: accepted
links: [jobs-wasm-first-llm-as-host, derive-is-of-what-it-was, homeostasis-over-hyperparameters, history-is-a-reference]
metadata:
  type: project
---

The user, thinking out loud on what keeps a job's blocks: "I'm leaning toward
giving jobs the same GC behavior as files, as in keep them when they're
referenced (in)directly by keep/anchor", and of a third kind referencing job and
result, "a job with anchor inputs and anchor output (something to re-run)". Told
that most of it was so already (a result links its job; a `derive` indexes job
to result) and that the new part is a job whose inputs are anchors, they put the
layers as "a pure functional language like Haskell the difference between `+ a
b` (open), `+ 1 2` (redex), and `3` (value)", and "Anchored inputs could also work
as a kind of trigger, the anchor changes and the job runs automatically." On
keeping: "Unsure what the policy should be with `hk job run` keeps because we
don't *exactly* have jobs in-use which demonstrate their use-case. It might just
end up being that like, the result gets tied into the GC graph by virtue of
`derive` claims on the blocks they're processing." Triggers: "we'll need to have
a zoo of trigger types, we can add those as-needed."

So:
- **A standing job** is a job block whose `wasi` and `in` may be anchors or
  `{anchor, path}`, with an `out` anchor. `hk job add|ls|rm`.
- **Looked at, not told**: the node's thread looks every 2 s; what the standing
  job is now makes a job, had or run, and `out` set on exit 0. Nothing kept
  between looks, so every way an anchor changes is had the same.
- **A machine's own** (`<repo>/standing/<cid>`), my choice: no two machines race
  to set `out`. Into the soup if one wants it on every machine. *Changed in
  0.20.0: they stand in the soup, see [[standing-jobs-stand-in-the-soup]].*
- **Kept**: the standing block (and so what it names that's fixed); results only
  while an anchor has them. `hk job run` keeps nothing; left open, as the user
  said.
- `out` may not be read by the job itself; cycles through two standing jobs
  aren't caught.
- Compiling programs ahead, as they land in the soup's folders, waits: the user
  thought the gap small (0.55 s against 0.29 s), and it matters most for
  triggered jobs on small files.

**Time and files (0.18.12).** Offered "a file arriving in a watched folder"
and timers next, the user said: "Files arriving and timers both seem like good
candidates for the next triggers, then we can talk about `hk.ask`". Both were
made inputs, so a job stays a function of what it's given (my choice):
- `--every <while>` gives `/in/time`, when the while began (UTC, from 1970);
  the clock stays 0. Missed whiles aren't made up for.
- `--each <name>=<folder>` is a job per file, its path the last argument;
  `out` a folder like it. Chosen over a `.souprules` `job=` rule, which I had
  offered: a rule leaves who runs it, and where its results go, unsaid. A rule
  could still name a standing job later. 30 s of running a look; folders
  whose files were all run are remembered (in memory, to save work alone).
