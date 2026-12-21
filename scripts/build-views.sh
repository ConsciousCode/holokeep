#!/usr/bin/env bash
# Build each view in views/ to WASM, as views/<name>.wasm: a copy of it in the
# soup's own views/ makes `name@<name>` work. So too each chunker in chunkers/,
# which `hk add -s <name>` finds in the soup's chunkers/, each extractor in
# extractors/, which `extract=<name>` finds in the soup's extractors/, and those of
# tests/views/, which only tests run. Needs Rust's WASM target:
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
