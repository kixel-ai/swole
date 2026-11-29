#!/usr/bin/env bash
# fx.sh <variant> <bench>: runs one swole fixture benchmark under a tool, bracketed by its requests.
set -euo pipefail
T=$(cd "$(dirname "$0")/.." && pwd)
# VG, Q, and BZIP2, as setup.sh resolved them.
source "$T/spike/paths"
D=$T/dl-dr/DynamoRIO-Linux-11.3.0-1
F=$(ls -t "$T"/../target/release/deps/fixture-* | grep -v '\.d$' | head -1)
b=$2
case $1 in
  native) set -- env ;;
  vg-none) set -- $VG -q --vgdb=no --tool=none ;;
  vg-swole) set -- $VG -q --vgdb=no --tool=callgrind --instr-atstart=no --dump-line=no --compress-strings=no --cache-sim=yes --branch-sim=yes --I1=32768,8,64 --D1=32768,8,64 --LL=8388608,16,64 --callgrind-out-file=$T/spike/out/fx.%p ;;
  qemu) set -- $Q ;;
  qemu-spike) set -- $Q -plugin $T/qplug/libspike.so ;;
  dr) set -- $D/bin64/drrun -- ;;
  *) echo "unknown variant $1" >&2; exit 2 ;;
esac
SWOLE_BENCH="crates/swole/benches/fixture.rs::$b" exec "$@" "$F"
