---
name: wasm-interpreted-first
description: WASM views start on an interpreter, with compiling to be grafted on that path later as compile + run (the user, 2026-12-19); the measurements of wasmi, wasmtime and Pulley that bear on it
metadata:
  type: project
---

The user: "let's get those comparisons just so we have the numbers but I think it would be
a good idea to start with the interpreter. Then later if we add compilation, it can be
grafted in on the interpreter path as compile + run".

Measured on ender, 2026-12-19: real decoders built to WASM (70 to 113 KB each) reading a
32 MB tar of C headers, best of three. "Built in" is the same Rust decoder run natively.
MB/s of what comes out:

| | built in | wasmtime, compiled | wasmi | wasmtime's Pulley |
|---|---|---|---|---|
| gzip | 526 | 199 | 67 | 22 |
| zstd | 414 | 152 | 54 | 16 |
| xz | 76 | 48 | 14 | 5 |
| bzip2 | 60 | 49 | 13 | 5 |
| ready to run | | 52 to 118 ms | under 1 ms | 56 to 162 ms |
| added to a binary (stripped) | | 15.5 MB (11.3) | 2.3 MB (1.5) | 15.7 MB (11.4) |

**Why wasmi:** a seventh of the size, and it starts at once, so it's the faster of the two
for small reads. Pulley isn't a way to have both: it needs the same compiler, and is three
times slower than wasmi.

**How to apply:**
- wasmi's API is nearly wasmtime's: one macro ran both here, with two lines that differ. Keep the
  engine behind one small module, so compiling is a second way through it.
- Counting fuel costs wasmi 4 to 14%. The counts differ between engines (2.9 and 1.5
  billion for the same gzip), so running out may only ever be an error, never part of a result.
- The xz decoder used (`lzma-rs`) holds all its output before giving any: another is needed.

See [[wasm-compiled-once]], [[few-views-built-in]].
