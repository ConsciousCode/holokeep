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

Jobs started by a trigger (a file changing, a timer); kept running, to be attached
to from any machine; sent to a machine that holds their inputs; and given a model to
ask, as a call of hk's treated as pure, rather than a network.

Source: `src/job.rs`, `src/job/wasi.rs`, `src/job/wasi/fd.rs`, `src/job/wasi/paths.rs`, `src/job/interpreted.rs`, `src/job/compiled.rs`, `src/fs/viewed.rs` (`job_named`), `tests/jobs/`.
