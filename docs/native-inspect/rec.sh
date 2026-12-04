#!/usr/bin/env bash
# Throwaway: record one rind benchmark's timed calls natively. Usage: rec.sh <out> <event> <period> <file> <bench> <iters> [cpu]
set -euo pipefail
out=$1 event=$2 period=$3 file=$4 bench=$5 iters=$6 cpu=${7:-6}
P=${PERF:-perf}
R=${RIND:?set RIND to rind's target/release/deps}
bin=$(ls "$R/$file"-* | grep -v '\.d$' | head -1)
printf '%s\n' "$iters" | SWOLE_BENCH="rind-bench/benches/$file.rs::$bench" SWOLE_TIME=1 SWOLE_VERSION=0.0.0 \
	taskset -c "$cpu" "$P" record -q ${RAW:+-R} -e "$event" -c "$period" -o "$out" "$bin" | grep 'swole sample' || true
echo "$bin" > "$out.bin"
