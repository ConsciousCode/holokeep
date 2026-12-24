---
name: asks-are-forwarded-not-jobs
description: "A job on a machine with no model for the role it asks forwards the ask to the user's other machines (rendezvous on the question's CID, each asked in turn), rather than the job being moved or placed by roles; roles are never announced; pins on a job's file stay the way to run it where a model is"
kind: decision
date: 2026-12-23
status: accepted
links: [hk-ask-answers-are-kept, standing-jobs-stand-in-the-soup, pins-are-keeps-on-machines, fewer-moving-parts]
metadata:
  type: project
---

After 0.21.0, a standing job could land on a machine with no `[ask]` and
fail there at every look. The user asked: "Maybe we could make some kind of
pin "resource" for models or parameters so they're tied to a machine? Then
when the job gets run by a machine that doesn't have it, it can be
transferred to one that does? Or do you have another idea?"

I proposed moving the ask, not the job, and the user chose it: "Forwarding
sounds like a good idea, start with that".

Why not move the job:
- A job doesn't say what it'll ask; the program picks the role as it runs.
- Handing a job off on failure needs every machine to agree on a negative
  ("M can't ask smart") so all pick the same next runner.
- Placement already has one job, to keep a job near what it reads.
- A pin on the job's file already runs it where a model is, when that's
  wanted (a job whose real work is the model).

So (0.22.0):
- **The ask travels** over `/holokeep/ask-model/1.0.0`, to members hosting
  the same user only, ranked by rendezvous on the question's CID (the same
  question goes to the same machine first, so duplicate answers are rare).
- **Roles are never announced**: asking is how it's found out, as a config
  may change at any time.
- **A member answers from its repo** (kept, or its own model), never
  forwarding again; the asker checks the answer is to the question and keeps
  it with its own `derive` and `keep`.
