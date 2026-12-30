---
name: request-ids-are-counted-per-protocol
description: libp2p request_response numbers each behaviour's outbound requests on its own, so an advert and a push can share an OutboundRequestId; audits looked answers up by id across both, an advert's answer went to the wrong audit, and the other waited for good, stopping every audit after it (the mesh `thin` flake, fixed in 0.23.11)
metadata:
  type: lesson
---

**What happened.** The mesh `thin` scenario failed about three runs in
four when it came after `lost` and `local`: ezra never heard the
sandbox's file's mtime. Logged audits on one showed audit 1 pushing as
request #4 while audit 2 advertised as request #4. `Audit::asked` held
both adverts and pushes, and `audit_of` took the first audit that had
the id: ezra's answer to audit 2's advert went to audit 1, which
ignored it, and audit 2 waited forever. While an audit's under way the
trickle starts no other, so nothing new was pushed to anyone, and the
file and its claims never reached ezra. Before the fix the scenario's
history decided whether the ids lined up, which is why it flaked by order.

**The rule.** An `OutboundRequestId` is only unique within its own
behaviour. Anything that keeps requests of two protocols must look each
answer up among its own protocol's requests only (`audit_advertising`,
`audit_pushing`). Trims already kept `awaiting` and `pushing` apart.

**Guard.** The mesh suite's own order, `lost` and `local` before `thin`
(4 of 4 passing after, 3 of 4 failing before); the ids can't be made in
a unit test. Found by logging, after the second guess was wrong: the
claims had arrived, then the cursor had passed, before the log showed
an audit that never finished. [[members-dialling-at-once]]
