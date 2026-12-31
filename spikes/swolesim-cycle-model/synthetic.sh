set -e
out=$1; mkdir -p $out
cargo build --release -p cargo-swole 2>&1 | tail -1
S=target/release/swole
time $S sim --report $out/sim.json -p swole --bench cycles > $out/sim.md
time $S bench --report $out/bench.json -p swole --bench cycles > $out/bench.md
