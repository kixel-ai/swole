#!/usr/bin/env bash
# tool.sh <variant> <bench-name>: runs one benchmark process under a named tool variant.
set -euo pipefail
T=$(cd "$(dirname "$0")/.." && pwd)
VG=/nix/store/bi3mnvps3yr4ir0jbd5vikqc4vra76xv-valgrind-3.27.1/bin/valgrind
Q=/nix/store/1qhvxs4f9a2vwpmniz8jfs1l6hyadwcl-qemu-11.1.2/bin/qemu-x86_64
D=$T/dl-dr/DynamoRIO-Linux-11.3.0-1
SIM=(--cache-sim=yes --branch-sim=yes --I1=32768,8,64 --D1=32768,8,64 --LL=8388608,16,64)
OUT=$T/spike/out; mkdir -p "$OUT"
v=$1; n=$2
case $v in
  native) set -- env ;;
  vg-none) set -- $VG -q --vgdb=no --tool=none ;;
  vg-swole) set -- $VG -q --vgdb=no --tool=callgrind --instr-atstart=no --dump-line=no --compress-strings=no "${SIM[@]}" --callgrind-out-file=$OUT/cg.%p ;;
  vg-nosim) set -- $VG -q --vgdb=no --tool=callgrind --instr-atstart=no --callgrind-out-file=$OUT/cg.%p ;;
  qemu) set -- $Q ;;
  qemu-insn) set -- $Q -plugin $T/qplug/libinsn.so ;;
  qemu-cache) set -- $Q -plugin $T/qplug/libcache.so,icachesize=32768,iassoc=8,iblksize=64,dcachesize=32768,dassoc=8,dblksize=64,cores=1 ;;
  qemu-cache-l2) set -- $Q -plugin $T/qplug/libcache.so,icachesize=32768,iassoc=8,iblksize=64,dcachesize=32768,dassoc=8,dblksize=64,l2=on,l2cachesize=8388608,l2assoc=16,l2blksize=64,cores=1 ;;
  qemu-floor-cb) set -- $Q -plugin $T/qplug/libfloor.so ;;
  qemu-spike) set -- $Q -plugin $T/qplug/libspike.so ;;
  qemu-floor-inline) set -- $Q -plugin $T/qplug/libfloor.so,mode=inline ;;
  dr) set -- $D/bin64/drrun -- ;;
  dr-inscount) set -- $D/bin64/drrun -c $D/samples/bin64/libinscount.so -- ;;
  dr-cachesim) set -- $D/bin64/drrun -t drcachesim -L1I_size 32K -L1I_assoc 8 -L1D_size 32K -L1D_assoc 8 -LL_size 8M -LL_assoc 16 -- ;;
  *) echo "unknown variant $v" >&2; exit 2 ;;
esac
exec "$T/spike/one.sh" "$n" "$@"
