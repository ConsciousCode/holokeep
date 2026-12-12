---
name: tag-names-percent-encoded
description: "under ~/soup/tags/, a tag's name writes `/`, `%` and NUL as a URL does (%2F, %25, %00), never an ad-hoc substitute; MIME tags are mime:type/subtype and mime:type/* (2026-12-11)"
metadata:
  type: decision
---

A tag's name can hold what a file's name can't. Under `tags/` the mount
writes `/`, `%` and NUL as `%2F`, `%25` and `%00`, and decodes any `%XX`
when a name is looked up. Tags keep their real names everywhere else
(`hk tag find mime:text/plain`, `user.xdg.tags`). Since 0.8.28.

The user, asked whether MIME tags should be spelled with `:` in place of
`/`: "I'm somewhat concerned about malicious tags when using ad-hoc
substitutions like "mime:text/plain" vs "mime:text:plain" - maybe
urlencode? `mime:text%2fplain` isn't pretty, but it's consistent".
A substitute character collides with a tag that really has it; an
encoding that also escapes `%` doesn't.

MIME tags (`scripts/tag-backfill.py`): `mime:type/subtype` with
`mime:type/*`, plus `mime:text/plain` and `mime:text/*` for whatever
`file` reads as text; nothing for `application/octet-stream` or empty
files. This follows [[finding-without-hierarchy]] point 5, with `mime:`
(the user's latest spelling) in place of `mimetype:`.

Left: inside a query, a term with `+`, `-` or `,` in its name still splits
(`mime:image/svg+xml,old`); a whole tag name on its own works. A tag with
`,` in its name breaks the `user.xdg.tags` list the same way.
