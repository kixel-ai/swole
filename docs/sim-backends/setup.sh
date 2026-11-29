#!/usr/bin/env bash
# setup.sh <dir>: lays out what the other scripts expect in <dir> (run them from <dir>/spike):
# moq at the commit measured, QEMU's contrib plugins and these prototypes built against nixpkgs'
# QEMU 11.1.2, and DynamoRIO 11.3.0-1. Then build swole's fixture and moq-json's
# codec bench (swole sim -- -p moq-json --bench codec --features bench, with RUSTFLAGS set), and
# write the bench binary's first 2 MB to spike/bzip2.in. <dir> is .tmp in a swole checkout, whose
# root names the benchmarks.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1" && cd "$1"
mkdir -p spike/out qplug moq dl-dr dl-qemu
cp "$here"/*.sh spike/
git -C "${MOQ:?set MOQ to a moq checkout}" archive 95165ab3f78a70b3164d9fd968cbca182fbb88ea | tar -x -C moq
gh release download release_11.3.0-1 -R DynamoRIO/dynamorio -p 'DynamoRIO-Linux-*.tar.gz' -D dl-dr
tar -xzf dl-dr/*.tar.gz -C dl-dr
tar -xf "$(nix build --no-link --print-out-paths nixpkgs#qemu.src)" -C dl-qemu --wildcards '*/contrib/plugins/*' '*/tests/tcg/plugins/*'
qemu=$(nix build --no-link --print-out-paths nixpkgs#qemu)
gd=$(nix build --no-link --print-out-paths nixpkgs#glib.dev)
go=$(nix build --no-link --print-out-paths nixpkgs#glib.out)
for src in dl-qemu/*/contrib/plugins/cache.c dl-qemu/*/tests/tcg/plugins/insn.c "$here"/spike.c "$here"/floor.c; do
	nix shell nixpkgs#gcc --command gcc -O2 -Wall -shared -fPIC -I"$qemu/include" -I"$gd/include/glib-2.0" \
		-I"$go/lib/glib-2.0/include" "$src" -o "qplug/lib$(basename "$src" .c).so" -L"$go/lib" -lglib-2.0 -Wl,-rpath,"$go/lib"
done
nix build --no-link --print-out-paths nixpkgs#bzip2.bin | sed 's|$|/bin/bzip2|' > spike/bzip2.path
echo '.tmp/moq/rs/moq-json/benches/codec.rs::benches::snapshot_budget::snapshot_budget::bounded[10000]' > spike/name
