#!/usr/bin/env bash
# whole.sh <variant>: compresses a fixed input with bzip2 under a tool, instrumented throughout.
set -euo pipefail
T=$(cd "$(dirname "$0")/.." && pwd)
# VG, Q, and BZIP2, as setup.sh resolved them.
source "$T/spike/paths"
D=$T/dl-dr/DynamoRIO-Linux-11.3.0-1
SIM=(--cache-sim=yes --branch-sim=yes --I1=32768,8,64 --D1=32768,8,64 --LL=8388608,16,64)
case $1 in
  native) set -- ;;
  vg-none) set -- $VG -q --vgdb=no --tool=none ;;
  vg-cg) set -- $VG -q --vgdb=no --tool=callgrind --callgrind-out-file=$T/spike/out/whole.%p ;;
  vg-cgsim) set -- $VG -q --vgdb=no --tool=callgrind "${SIM[@]}" --callgrind-out-file=$T/spike/out/whole.%p ;;
  vg-cgoff) set -- $VG -q --vgdb=no --tool=callgrind --instr-atstart=no "${SIM[@]}" --callgrind-out-file=$T/spike/out/whole.%p ;;
  qemu) set -- $Q ;;
  qemu-insn) set -- $Q -plugin $T/qplug/libinsn.so ;;
  qemu-cache-l2) set -- $Q -plugin $T/qplug/libcache.so,icachesize=32768,iassoc=8,iblksize=64,dcachesize=32768,dassoc=8,dblksize=64,l2=on,l2cachesize=8388608,l2assoc=16,l2blksize=64,cores=1 ;;
  qemu-floor-cb) set -- $Q -plugin $T/qplug/libfloor.so ;;
  qemu-spike) set -- $Q -plugin $T/qplug/libspike.so,active=1 ;;
  qemu-floor-inline) set -- $Q -plugin $T/qplug/libfloor.so,mode=inline ;;
  dr) set -- $D/bin64/drrun -- ;;
  dr-inscount) set -- $D/bin64/drrun -c $D/samples/bin64/libinscount.so -- ;;
  dr-cachesim) set -- $D/bin64/drrun -t drcachesim -L1I_size 32K -L1I_assoc 8 -L1D_size 32K -L1D_assoc 8 -LL_size 8M -LL_assoc 16 -- ;;
  *) echo "unknown variant $1" >&2; exit 2 ;;
esac
exec "$@" $BZIP2 -9 -c "$T/spike/bzip2.in"
