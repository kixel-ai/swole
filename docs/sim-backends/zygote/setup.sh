#!/usr/bin/env bash
# Run from the archived swole root with a fresh .tmp and local moq/rind checkouts.
set -euo pipefail
root=$PWD
src=$root/docs/sim-backends/zygote
test -f "$src/fork.patch"
test ! -e .tmp/experiment
mkdir -p .tmp
mkdir .tmp/{experiment,moq,rind,edge}
mkdir .tmp/edge/benches
cp "$src/edge.rs" .tmp/edge/benches/
cp "$src/edge.toml" .tmp/edge/Cargo.toml
cp -a Cargo.toml Cargo.lock crates skills LICENSE-* README.md rust-toolchain.toml .tmp/experiment/
patch -d .tmp/experiment -p1 < "$src/fork.patch"
git -C "${MOQ:-$HOME/work/moq}" archive 014fee96eb678bdff2597b5924327f89083c2123 | tar -x -C .tmp/moq
git -C "${RIND:-$HOME/work/rind}" archive 27bc3d0ce5063344cece2753670a0ae78a2d794e | tar -x -C .tmp/rind
patch -d .tmp/rind -p1 < "$src/rind.patch"
for dir in moq rind; do
  sed -i 's|^swole = { git = .*|swole = { path = "../../crates/swole" }|' ".tmp/$dir/Cargo.toml"
  grep -F 'swole = { path = "../../crates/swole" }' ".tmp/$dir/Cargo.toml"
done
if [[ ${1-} = sources ]]; then exit; fi
export RUSTFLAGS="" CARGO_BUILD_JOBS=4
unset CARGO_TARGET_DIR
build_runner() {
  cargo build --locked --release --bin swole --target-dir "$root/.tmp/tools"
  cp "$root/.tmp/tools/release/swole" "$root/.tmp/$1"
}
build_runner v5
(
  cd .tmp/experiment
  build_runner ref
  for variant in enter pack mru; do
    patch -p1 < "$src/$variant.patch"
    build_runner "$variant"
    patch -R -p1 < "$src/$variant.patch"
  done
  patch -p1 < "$src/v4.patch"
  build_runner v4
)
CARGO_TARGET_DIR="$root/.tmp/fix-build" .tmp/v5 list --bench fixture > .tmp/fixture.names
(cd .tmp/moq
  for target in codec table; do
    ../v5 list -p moq-json --features bench --bench "$target" > "../$target.names"
  done
  ../v5 list -p kio --bench channel > ../channel.names
)
(cd .tmp/rind
  ../v5 list -p rind-bench --bench sha2 --bench rustls > ../rind.names
)
