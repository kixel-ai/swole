#!/usr/bin/env bash
# Lints the libraries build.rs compiles with rustc directly, bypassing Cargo's workspace lints, and
# writes their dep-info to the given directory.
set -euo pipefail
out=${1:?usage: $0 <output directory>}
mkdir -p "$out"
lint() {
	clippy-driver --edition=2024 --crate-type=cdylib -Cpanic=abort --emit=metadata,dep-info --out-dir "$out" \
		-D warnings \
		-D clippy::undocumented_unsafe_blocks \
		-D clippy::allow_attributes_without_reason \
		-D clippy::correctness \
		-D clippy::suspicious "$@"
}
host=$(rustc -vV | awk '/^host:/ {print $2}')
targets=("$host")
# Only the x86_64 Linux queue has cross targets. The native CI toolchains are minimal.
if [[ "$host" == x86_64-unknown-linux-gnu ]]; then
	targets+=(aarch64-unknown-linux-gnu aarch64-apple-darwin)
fi
preloads=crates/cargo-swole
for target in "${targets[@]}"; do
	case "$target" in
		*-unknown-linux-gnu)
			lint --target "$target" $preloads/preload_bench.rs
			lint --target "$target" --cfg heap $preloads/preload_bench.rs
			lint --target "$target" --cfg test_shim $preloads/preload_test.rs
			;;
		*-apple-darwin)
			lint --target "$target" $preloads/interpose.rs
			lint --target "$target" $preloads/test_interpose.rs
			;;
	esac
done
