#!/usr/bin/env bash
# fx.sh <variant> <bench>: runs one swole fixture benchmark under a tool, bracketed by its requests.
set -euo pipefail
T=$(cd "$(dirname "$0")/.." && pwd)
VG=/nix/store/bi3mnvps3yr4ir0jbd5vikqc4vra76xv-valgrind-3.27.1/bin/valgrind
Q=/nix/store/1qhvxs4f9a2vwpmniz8jfs1l6hyadwcl-qemu-11.1.2/bin/qemu-x86_64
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
