#!/usr/bin/env bash
# time.sh <out.json> <cpu> <label> <dir> -- ENV=... PROGRAM ARGS...
# Times one benchmark process natively, under Nulgrind (swole's heap pass), under Callgrind as
# `swole sim` counts it, and under swole-sim (counting and heap in one pass), each pinned to
# <cpu>: the minimum of hyperfine's runs after a warm-up.
set -euo pipefail
out=$1 cpu=$2 label=$3 dir=$4; shift 5
here=$(cd "$(dirname "$0")/.." && pwd)
S=${SWOLE_SIM:-$here/target/release/swole-sim}
envs=(); while [[ $1 == *=* ]]; do envs+=("$1"); shift; done
prog=("$@")
CG="valgrind -q --tool=callgrind --instr-atstart=${ATSTART:-no} --dump-line=no --compress-strings=no --cache-sim=yes --branch-sim=yes --I1=32768,8,64 --D1=32768,8,64 --LL=8388608,16,64 --callgrind-out-file=${OUTDIR:?}/cg.%p"
NG="valgrind -q --tool=none"
SS="$S ${SSFLAGS:-} --out ${OUTDIR:?}/ss.json --"
cd "$dir"
hyperfine -N -w 1 -r "${RUNS:-7}" --export-json "$out" \
  -n native "taskset -c $cpu env ${envs[*]} ${prog[*]}" \
  -n nulgrind "taskset -c $cpu env ${envs[*]} $NG ${prog[*]}" \
  -n callgrind "taskset -c $cpu env ${envs[*]} $CG ${prog[*]}" \
  -n swole-sim "taskset -c $cpu env ${envs[*]} $SS ${prog[*]}" >/dev/null
python3 "$here/scripts/summary.py" "$out" "$label"
