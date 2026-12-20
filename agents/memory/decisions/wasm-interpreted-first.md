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

**The compiled column is too low** (found 2026-12-19, when the user asked why compiling didn't get
closer to native): each figure counts the time to compile, 52 to 118 ms, as running. Of gzip's 154 ms
compiled, 53 were that. Running alone it's about 320 MB/s to native's 520, so some 1.6 times slower, and
zstd much the same. Tried for the rest, on gzip:

- not what it is: a 64-bit rather than 32-bit buffer of bits in the decoder, WASM's SIMD, its bulk
  memory copies;
- a few ms of it: the checksum, which has instructions of its own natively;
- already had for nearly nothing: checking that each access is inside its memory. wasmtime leaves
  that to the CPU's page tables. With the checks made in code, it's some 1.5 times slower again.

So what's left is in the code generated, and nobody's looked further. Compiling once and keeping it
([[wasm-compiled-once]]) saves more than the rest on files under some 50 MB.

**Why wasmi:** a seventh of the size, and it starts at once, so it's the faster of the two
for small reads. Pulley isn't a way to have both: it needs the same compiler, and is three
times slower than wasmi.

**How to apply:**
- wasmi's API is nearly wasmtime's: one macro ran both here, with two lines that differ. Keep the
  engine behind one small module, so compiling is a second way through it.
- Counting fuel costs wasmi 4 to 14%. The counts differ between engines (2.9 and 1.5
  billion for the same gzip), so running out may only ever be an error, never part of a result.
- `views/xz` uses `lzma-rust2`, which gives its output as it goes, and `views/zstd` `structured-zstd`: 21 and 115 MB/s
  on wasmi, to 14 and 54 for the decoders measured above. `structured-zstd` doesn't compare checksums unless it's told to.

See [[wasm-compiled-once]], [[few-views-built-in]].
