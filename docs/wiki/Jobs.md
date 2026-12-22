A *job* is a WASM program run over files it's handed, once. What it makes is kept,
and asking for the same job again gives back what it made the first time, without
running it again. Jobs are where hk's programs go past [[Views]] and the
[[Importing#Extractors: what a file says of itself|extractors]], which only read
one file: a job reads several, and makes files of its own.

```
hk job run <program> [--in <name>=<path|cid>]... [-- <args>...]
```

The program is found by its name in the soup's `jobs/` (`jobs/<name>.wasm`), by a
path of the soup, or by its CID. Each `--in` puts what it names at `/in/<name>`: a
file as a file, a directory as all that's in it. A path given alone goes by its own
name (`--in ~/soup/notes` is `/in/notes`).

## What a job may do

The program is built for WASI, the WebAssembly system interface, in its first
version (Rust's `wasm32-wasip1` target): an ordinary program, using files, its
arguments and printing, as any other would. What it can reach is only this:

| | |
|---|---|
| `/in` | What it's handed, read only. Nothing in it can be written, made, renamed or removed. Blocks are read as the program reads them, by CID, so nothing's copied first. |
| `/out` | A directory of its own, empty to start with. What's there once it's done is what it made, a directory. |
| Standard output and error | Shown as it runs, and kept. Standard input is empty. |
| Arguments | What follows `--`, after a name of `job`. |
| Environment | None. |
| The clock | Always the epoch (1970-01-01), and a sleep is over at once. |
| Randomness | The same bytes each time the same job is run, worked out from the job. |
| Network | None. |

So a job's output depends on nothing but the job: the same program, arguments and
inputs make the same files, on any machine, every time. That's what lets one be run
once and had after.

## The blocks

A job is a dag-cbor block naming all it depends on:

```
{wasi: <program>, args: [<arg>, ...], in: {<name>: <cid>, ...}}
```

What it made is a second block:

```
{job: <job>, out: <directory>, stdout: <file>, stderr: <file>, exit: <code>}
```

with `trap: <why>` in place of `exit` if the program went wrong (as a WASM trap,
such as a panic). It's said to have been made from the job by a `derive` claim
(see [[Claims]]) with `by: "job"`, signed as any other. That claim is how a job is
found to have been run: `hk job run` looks for it first, and if it's there, shows
what the job printed then and gives its `out` again. A job that ended badly is kept
the same way, since running it again would end the same.

A program that can't be run at all (not WASM, no `_start`, or wanting a call hk
doesn't give) isn't kept: nothing's said, so a later hk that can run it will.

## Standing jobs

A *standing job* is run again whenever what it reads changes (since 0.18.11). Its
program and inputs may be anchors, or paths in them, read as they are now, and it may
name an anchor to put what it makes in:

```
hk job add <program> [--in <name>=<path|cid>]... [--every <while>] [--each <name>=<path|cid>] [--out <anchor>] [-- <args>...]
hk job ls                # this machine's standing jobs, and what each is now
hk job rm <cid>          # stop one
```

A path of the soup is kept as the anchor it's in and the path within it, so it's
whatever's there each time it's looked at; a CID stays that CID, unless it's an
anchor's. A program named by its name alone is `jobs/<name>.wasm` at the soup's top,
so putting a new one there runs its standing jobs again. `--out` must be an anchor (a
directory at the soup's top is one) that the job doesn't read, or it would make
itself run for ever.

The node looks at each standing job every two seconds. What its program and inputs
are now makes a [[#The blocks|job]]; if that's been run, it's had, and if not, it's
run. If it ended well, the `--out` anchor is set to what it made, unless it's that
already. Nothing's remembered from one look to the next but to save work: each works
out what's so and makes it so. So a change from anywhere is had at the next look: saved through
the mount, set by `hk anchor set`, or arriving from another machine. While an anchor
it reads is nothing yet, or a path in one isn't there, it waits. What goes wrong is
said in the node's log once, until it's something else.

### Every while

`--every 1h` (or `30m`, `1d`: a number and `s`, `m`, `h` or `d`) runs it each hour too
(since 0.18.12). It's given `/in/time`, a file holding when the hour it's in began, in
seconds since 1970: so each hour's is a new job, and run, while within the hour it's
the same, and had. The whiles are counted from 1970 in UTC, so `--every 1d` is run
just after midnight UTC. A while missed, as the node was off, isn't made up for: it's
run for the while it is when it's next looked at. The job's clock is still 0, so what
it makes still depends on what it's given alone.

### On each file

`--each <name>=<folder>` runs it on each file in a folder, and in folders in that
(since 0.18.12): one job a file, given the file as `/in/<name>`, and its path in the
folder after whatever else it's asked (`sub/b.txt`). Each file's job is had once it's
been run, so it's the files that arrive or change that are run, wherever they came
from: saved through the mount, imported by `hk watch`, or arriving from another
machine. `--out` is set to a folder like the one read, holding for each file a
directory by its name of what its job made (`sub/b.txt/counts`). A file whose job
failed, or made nothing, is left out, and so is a folder left empty.

A look spends at most 30 seconds running one standing job's files, then sets `--out`
to what's been made so far and lets the others have their turn: a folder of thousands
is worked through a while at a time, with what's done showing as it goes. A folder
the same as at the last look, and all of whose files' jobs have been run, isn't
walked again, but that's remembered only while the node runs.

### As terms

As in a functional language, a standing job is a term with variables in it,
`+ a b`; what it is at a given moment is a job, `+ 1 2`, which is worked out once;
and what that made is its value, `3`.

A standing job is a block shaped as a job is, but whose `wasi` and `in` may be
anchors, or `{anchor, path}`, and with an `out` anchor:

```
{wasi: <program>, args: [...], in: {<name>: <cid> | {anchor, path} | {every: <seconds>}},
 each: {<name>: <cid> | {anchor, path}}, out: <anchor>}
```

A machine's standing jobs are its own: each is a file in `<repo>/standing/`, named
by the standing job's CID, so it's only run where it was added, and no two machines
race to set the same anchor. The block is kept (see [[Replication and Retention]]),
and with it what it names that's fixed. What a job made is kept while an anchor has
it, as `--out` does.

## Compiled

A job's program is compiled to the machine's own code before it's run (since
0.18.10), by wasmtime, as [[Views]] are once they've run a while: a
job is long enough that compiling is soon paid for. What it's compiled to is kept in
the user's cache, `~/.cache/holokeep/jobs`, by the program's CID and the engine's
version, settings and CPU, and only what this user compiled on this machine is ever
loaded. So a program is compiled once a machine, however many jobs run it. Built
without the `compile` feature, or on a CPU wasmtime can't compile for, it's
interpreted, which makes the same files, only slower.

Unlike a view, a job isn't counted as it runs: it's stopped as any process is.

## Writing one

Any language that builds for `wasm32-wasip1` will do. In Rust,
`cargo build --release --target wasm32-wasip1` (after
`rustup target add wasm32-wasip1`) builds one, and `std::fs` reads `/in` and writes
`/out` as it would any directory. `scripts/build-views.sh` builds those in the
repository's `jobs/` and `tests/jobs/`.

What's said of a program's files has every time as the epoch, and the order a
directory's listed in is by name, so neither varies from one run to the next.

## Still to come

Jobs started by other triggers (a file arriving in a watched folder, a timer); kept
running, to be attached to from any machine; sent to a machine that holds their inputs; and given a model to
ask, as a call of hk's treated as pure, rather than a network.

Source: `src/job.rs`, `src/job/wasi.rs`, `src/job/wasi/fd.rs`, `src/job/wasi/paths.rs`, `src/job/interpreted.rs`, `src/job/compiled.rs`, `src/job/standing.rs`, `src/fs/viewed.rs` (`job_named`), `tests/jobs/`.
