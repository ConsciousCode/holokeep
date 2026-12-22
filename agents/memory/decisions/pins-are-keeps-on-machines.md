---
name: pins-are-keeps-on-machines
description: "Pins (0.19.0): a keep with `on: [device keys]`, given by machine name; the device fetches and never trims what it keeps; over capacity, newer pins are refused and logged, existing pins first; before jobs are placed by pins"
kind: decision
date: 2026-12-21
status: accepted
links: [copies-are-a-balance, capacities-are-stated, standing-jobs-are-open-terms, fewer-moving-parts, homeostasis-over-hyperparameters]
metadata:
  type: project
---

The user raised pins as a skipped feature: "'pinning' files to a particular
node, effectively giving it infinite utility to store", and as where jobs could
run: "maybe jobs could be pinned and thus that node runs it (though it wouldn't
be necessarily exclusive...). Or perhaps, with no or non-exclusive pins they
could be selected by rendezvous hash based on which nodes hold it?"

Asked three questions, they said:
- Over capacity: "should refuse new pins and also warn for a diagnostic,
  prioritizing the existing pins."
- Naming: "`--on` should take machine names and translate them to their device
  keys because that's less surprising and more friendly to users."
- Order: "pins before jobs, that gives us a simpler test case expanded to
  something more abstract".

So:
- **A keep with `on`**, not a claim kind of its own (my choice, fewer moving
  parts): the keep machinery holds it already. Older builds refuse a claim with
  a field they don't know, hence 0.19.0, and SCHEMA 29 (`keep_on`,
  `pin_refused`).
- **The device decides**: it holds its pins in the order they came to it while
  they fit its capacity (every volume's together), refusing the rest, so
  existing pins come first. Stateless, as standing jobs are: `pin::look` every
  10 s works it out again. Pinning on this machine, the CLI refuses before
  signing; on another, it's refused there (no protocol asks a machine's room).
- **Sizes**: what's here, plus link `tsize` for what isn't, guessing the rest
  by what's here or 256 KiB. A pin of what's all elsewhere may be refused until
  enough's known.
- **Never trimmed** there (`Trim::start` passes it over); copies elsewhere
  balance as before, the pinned one counted.
- Not yet: other accounts a node serves don't hold pins; jobs placed by pins,
  with rendezvous hashing among holders when unpinned.
