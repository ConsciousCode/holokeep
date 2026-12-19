---
name: a-derive-is-signed-of-one-file-read
description: "`hk derive run` (0.15.1) watches what a command opens through the mount, and signs a `derive` only where the process that wrote a file read exactly one file of the soup; what read several is listed for the user to say; `hk shell` with no machine watches every command but only lists what it saw (0.15.2); binaries saying it themselves are to come"
kind: decision
date: 2026-12-18
status: accepted
links: [derive-is-of-what-it-was, no-silent-privilege, homeostasis-over-hyperparameters]
metadata:
  type: project
---

The user is "definitely partial to the wrapper", and gave the rule: "What if we
add a rule that `derive` is only is only signed if the process opened (at most?)
one file? There's still false positives and negatives but I think it would be
more conservative. Biggest problem is stuff like config files..."

**How.** `<repo>/making/<pid>` exists while a command is watched. Each mount
notes there what any process under that pid opens, writes to, empties and
renames, as the kernel says who asks. No root, no tracing. `src/making.rs` judges
it once the command ends.

- **By process**, so a loop over files is many of one, not one of many. One
  that read nothing itself, as at the end of a pipe, is judged by the whole command.
- **Who writes a file, not who opened it**: `dash` opens `> out` itself, for the
  program it runs, and had read the script. Going by the opener credited a script
  as the source.
- Opened, not read: what's in the kernel's cache is read without the mount hearing.
- What's run isn't read (the kernel's flag for it), but a script is, by its shell.
- `>` reaches the mount as an open to write, then emptied. Emptied later by a
  program that had read it, it's taken the same way: a false "made anew".
- Nothing said of what failed, is empty, is a copy, or was changed in place.
- Only the program's name is kept, as a command line may hold a password.

**A shell of one's own** (0.15.2): `hk shell`, naming no machine, runs the user's
shell and watches each command, by its process group. It signs nothing: what's
made goes in `seen.db`, beside the catalog and never sent, till `hk derive seen
--sign`. The shell has the terminal itself, with no terminal of `hk`'s between
them: nothing needs one yet, and it's what "weird things ordinary bash couldn't
do" would need first. What the shell's own process reads or writes isn't judged,
as it's one process for every command.

**To come, by the user**: "What would really be nice is if we could get binaries
to make the derive claims themselves, but recording for now is better than
nothing." Then "a shell
proxy", and holokeep as "a virtualized computer spread across multiple physical
machines", and some day "an unholy abomination of Plan9/Inferno and Metal from
'The Birth & Death of JavaScript' via wasm". With wasm, what a program can open
is what it's handed, so what it was made from would be known, not guessed.
