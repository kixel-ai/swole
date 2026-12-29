#!/usr/bin/env bash
set -euo pipefail
src=$PWD/docs/sim-backends/zygote
export RUSTFLAGS="" CARGO_BUILD_JOBS=4
unset CARGO_TARGET_DIR
out=.tmp/measured
mkdir "$out"
targets=(fixture codec channel sha2 rustls table)
python3 "$src/run.py" verify "${targets[@]}" > "$out/dataset0.jsonl"
python3 "$src/run.py" threads fixture channel > "$out/dataset1.jsonl"
for i in 1 2; do
  python3 "$src/run.py" threads fixture channel >> "$out/thread-repeats.jsonl"
done
python3 "$src/run.py" time fixture codec sha2 rustls > "$out/dataset2.jsonl"
python3 "$src/run.py" phase fixture codec sha2 rustls > "$out/phases.jsonl"
python3 "$src/run.py" v4 fixture > "$out/trace0.jsonl"
python3 "$src/run.py" barrier fixture > "$out/trace1.jsonl"
python3 "$src/run.py" fast "${targets[@]}" > "$out/trace2.jsonl"
python3 "$src/run.py" walk table > "$out/walk.jsonl"
python3 "$src/edges.py" > "$out/edge-controls.jsonl"
python3 "$src/summarize.py" "$out"
