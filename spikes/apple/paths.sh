#!/bin/bash
# Run at repository root, with prepared spike and a clean .tmp/s and .tmp/long*.
set -euo pipefail
for path in .tmp/s ".tmp/long-$(printf '%0100d' 1)"; do
    mkdir -p "$path/spikes/apple" "$path/.tmp"
    git archive HEAD Cargo.toml Cargo.lock crates rust-toolchain.toml | tar -x -C "$path"
    cp -R spikes/apple/{src,Cargo.toml,Cargo.lock,build.rs,probe.c} "$path/spikes/apple/"
    cp .tmp/trampoline.rs "$path/.tmp/"
    for dep in moq rind; do ln -s "$PWD/.tmp/$dep" "$path/.tmp/$dep"; done
    (cd "$path/spikes/apple" && cargo build --locked --release)
done
