#!/usr/bin/env bash
# Throwaway, runs on the Intel host: rrec.sh <out> <event> <period> <file> <bench> <iters> [cpu]
set -euo pipefail
cd ~/.cache/native-spike
out=$1 event=$2 period=$3 file=$4 bench=$5 iters=$6 cpu=${7:-2}
bin=$(ls ./"$file"-* | head -1)
printf '%s\n' "$iters" | SWOLE_BENCH="rind-bench/benches/$file.rs::$bench" SWOLE_TIME=1 SWOLE_VERSION=0.0.0 \
	taskset -c "$cpu" perf record -q -e "$event" -c "$period" -o "$out" "$bin" 2>&1 | grep -E 'swole sample|rror' || true
