---
name: forms-arent-indexes
description: "tables are compression by schema; the catalog is the one index"
kind: decision
date: 2026-11-30
status: current
links: [structure-stays-with-the-catalog, stores-intern-per-database]
modified: 2026-11-30
metadata:
  type: project
---

**Decision.** Table forms (UnixFS nodes as rows, dag-cbor as JSONB,
claims as rows) are compression by schema, from Nayuki's point that
tables hold well-known blocks more compactly than raw bytes. That they
can be queried is a side effect. Volumes need no index of their own.

The catalog is the one index, rebuildable from the volumes, on a disk
that can fail like any other. Where a form's tables sit in the catalog's
own database, the catalog uses them rather than keep the same again.
Elsewhere it needs only what its queries need: links (`refs`), the claim
index apart from claim rows, and what `file_root`, `rehome` and the
mount-point scan read of `unixfs_*`.
