#!/usr/bin/env bash
# Build each view in views/ to WASM, as views/<name>.wasm: a copy of it in the
# soup's own views/ makes `name@<name>` work. Needs Rust's WASM target:
# `rustup target add wasm32-unknown-unknown`.
set -euo pipefail
cd "$(dirname "$0")/../views"
for dir in */; do
    name=${dir%/}
    # So where it's built isn't in it
    (cd "$name" && RUSTFLAGS="--remap-path-prefix=$HOME=/home --remap-path-prefix=$PWD=/views" \
        cargo build --quiet --locked --release --target wasm32-unknown-unknown --target-dir ../../target/views)
    cp "../target/views/wasm32-unknown-unknown/release/$name.wasm" "$name.wasm"
    echo "$name.wasm, $(stat -c %s "$name.wasm") bytes"
done
