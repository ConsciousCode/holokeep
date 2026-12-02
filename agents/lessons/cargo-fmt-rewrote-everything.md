---
kind: lesson
date: 2026-11
status: current
guard: AGENTS.md, "Never run cargo fmt"
links: []
---

**What happened.** `cargo fmt` was run once by mistake. The repo isn't
rustfmt-formatted (its long lines are on purpose), so fmt rewrote every
file, and it had to be undone.

**The rule.** Never run `cargo fmt`.
