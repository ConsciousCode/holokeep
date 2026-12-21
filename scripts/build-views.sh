#!/usr/bin/env bash
# Build each view in views/ to WASM, as views/<name>.wasm: a copy of it in the
# soup's own views/ makes `name@<name>` work. So too each chunker in chunkers/,
# which `hk add -s <name>` finds in the soup's chunkers/, each extractor in
# extractors/, which `extract=<name>` finds in the soup's extractors/, and those of
# tests/views/, which only tests run, and the jobs below. Needs Rust's WASM target:
# `rustup target add wasm32-unknown-unknown`.
set -euo pipefail
top=$(realpath "$(dirname "$0")/..")
for dir in "$top"/views/*/ "$top"/chunkers/*/ "$top"/extractors/*/ "$top"/tests/views/*/; do
    name=$(basename "$dir") within=$(dirname "$dir")
    cd "$within"
    # So where it's built isn't in it
    (cd "$name" && RUSTFLAGS="--remap-path-prefix=$HOME=/home --remap-path-prefix=$PWD=/views" \
        cargo build --quiet --locked --release --target wasm32-unknown-unknown --target-dir "$top/target/views")
    cp "$top/target/views/wasm32-unknown-unknown/release/$name.wasm" "$name.wasm"
    echo "$name.wasm, $(stat -c %s "$name.wasm") bytes"
done
# Jobs are WASI commands, which `hk job run <name>` finds in the soup's jobs/;
# those of tests/jobs/ only tests run. Needs `rustup target add wasm32-wasip1`.
for dir in "$top"/jobs/*/ "$top"/tests/jobs/*/; do
    [ -d "$dir" ] || continue
    name=$(basename "$dir") within=$(dirname "$dir")
    cd "$within"
    (cd "$name" && RUSTFLAGS="--remap-path-prefix=$HOME=/home --remap-path-prefix=$PWD=/jobs" \
        cargo build --quiet --locked --release --target wasm32-wasip1 --target-dir "$top/target/views")
    cp "$top/target/views/wasm32-wasip1/release/$name.wasm" "$name.wasm"
    echo "$name.wasm, $(stat -c %s "$name.wasm") bytes"
done
