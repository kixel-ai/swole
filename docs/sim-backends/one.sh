#!/usr/bin/env bash
# one.sh <bench-name> <tool...>: runs one moq-json codec benchmark under a tool prefix.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
name=$1; shift
bin=$(ls "$ROOT"/moq/target/release/deps/codec-* | grep -v '\.d$' | head -1)
cd "$ROOT/moq/rs/moq-json"
CODSPEED_ISOLATED_BENCHMARK="$name" CODSPEED_CARGO_WORKSPACE_ROOT="$ROOT/moq" exec "$@" "$bin"
