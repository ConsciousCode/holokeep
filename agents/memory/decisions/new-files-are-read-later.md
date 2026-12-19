---
name: new-files-are-read-later
description: "adding a file only notes it as unread, and the node reads it in the background: its type (`file`) and its words, indexed in words.db beside the catalog for hk find; the index is settled against what's tagged as text, not queued (0.14.0, 2026-12-18)"
kind: decision
date: 2026-12-18
status: accepted
links: [finding-without-hierarchy, recall-is-pushed, homeostasis-over-hyperparameters, stores-intern-per-database]
metadata:
  type: project
---

0.13.3 sniffed files as they were added, which made `hk add` of small files
4x slower. The user: "Agggh 4x slowdown is pretty bad... Could we have some
kind of journal or queue for bigger tasks to be run in the background?"

- **Noted in the import's own transaction** (`unread`), so nothing's missed
  if the add or the node is stopped. `ext:` tags are cheap and still given
  at once. Where no node runs, `hk add` reads what it added itself.
- **One reading does both**: the first 64 KiB gives the type and, if it's
  text, the words.
- **The index isn't queued but settled**: text files held here against files
  indexed, at start and every ten minutes (0.2 s for 42,000). That takes up
  what other machines added, lets go of what's gone, and makes a deleted
  index again, all by one rule.
- **The index is a file of its own**, `words.db`: writing it would hold the
  catalog's lock, and it can always be made again.
- **It keeps where each word is.** Without that (`detail=none`) it's a
  quarter the size, but SQLite ranks every match alike; a test caught it.
- Other accounts and thin clients still read their own files as they add
  them: signing for them later needs keys that may be locked by then.

On a copy of ender's catalog: 42,229 text files indexed in 7 s, 111 MB.
`hk find` went from 2.7 s to 0.55 s, nearly all from `ClaimStore::anchors`,
which asked a view that asks of each set whether each other counts.
