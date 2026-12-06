#!/usr/bin/env bash
# xhost.sh <root> <outdir> [--cpuid FILE]: counts each row under swole-sim with a fixed
# environment, from binaries at the same absolute paths on every host, and prints each dump's hash.
set -euo pipefail
root=$1 out=$2; shift 2
S=$root/xhost/bin/swole-sim
mkdir -p "$out"
run() { # name dir env... -- program args...
	local name=$1 dir=$2; shift 2
	rm -f "$out/$name.json"
	(cd "$dir" && env -i PATH=/usr/bin:/bin HOME=/nonexistent LANG=C "$@" >/dev/null 2>&1)
	printf '%-34s %s  %s\n' "$name" "$(md5sum <"$out/$name.json" | cut -c1-12)" \
		"$(grep -v Metadata "$out/$name.json" | head -1 | grep -o '"Ir":[0-9]*,"Dr":[0-9]*')"
}
B=$root/xhost/bin
P=rs/moq-json/benches/codec.rs::benches
run fixture "$root" SWOLE_VERSION=0.1.3 'SWOLE_BENCH=crates/swole/benches/fixture.rs::sized[4000]' $S "$@" --out "$out/fixture.json" -- $B/fixture
for n in 'snapshot_budget::snapshot_budget::bounded[10000]' 'producer::producer::snapshot[big_static]'; do
	f=$(echo "$n" | sed 's/.*:://; s/[^a-z0-9]/_/g')
	run "moq-$f" "$root/moq/rs/moq-json" CODSPEED_CARGO_WORKSPACE_ROOT=$root/moq "CODSPEED_ISOLATED_BENCHMARK=$P::$n" \
		$S "$@" --out "$out/moq-$f.json" -- $B/codec
done
for n in 'group[x25519/ring]' 'group[x25519mlkem768/rind]' 'key[ecdsa-p384/rind]' 'key[ml-dsa-44/rind]'; do
	f=$(echo "$n" | sed 's/[^a-z0-9]/_/g')
	run "rind-$f" "$root/rind/rind-bench" "SWOLE_BENCH=rind-bench/benches/rustls.rs::rustls_full_handshake_$n" \
		$S "$@" --out "$out/rind-$f.json" -- $B/rustls-696d9f001a058d1b
done
run bzip2 "$root/xhost" $S "$@" --instr-atstart --out "$out/bzip2.json" -- \
	/nix/store/ic27066xy2xgdddziwnnh7kl6gx25mps-bzip2-1.0.8-bin/bin/bzip2 -9 -k -c -f in.bin
