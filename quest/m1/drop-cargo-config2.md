# [M] Drop cargo-config2 from cargo-swole's dependency graph

## Goal

Remove `cargo-config2` from `crates/cargo-swole/Cargo.toml` and replace its usage in `crates/cargo-swole/src/test.rs` (`rustc`/wrapper resolution, host triple, `build.target`, and `target.<triple>.runner` / `target.'cfg(..)'.runner` lookup) using `toml` and Cargo/`rustc` probes already in `cargo-swole`, shortening the cold build critical path while preserving all existing `swole test` target-runner chaining and cross-target tests.

Non-goals: dropping `serde`'s `derive` feature across `cargo-swole` (which `cargo-swole`'s own structs use) or replacing `syn` in `swole-macros` (tracked separately in [kixel-ai/swole#293](https://github.com/kixel-ai/swole/issues/293)); changing `swole test`'s CLI or `target.<triple>.runner` semantics.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`, [#292](https://github.com/kixel-ai/swole/issues/292)): ✅ import `cargo-config2` removal into `m1` (with `#292`'s `justfile` clippy fusion split into [ci-clippy-fusion](/quest/m0/ci-clippy-fusion.md) in `m0`), leaving `#293` as an open GitHub issue until `rust-lite`/`vango` mature (rejected: putting `cargo-config2` in `m0`; leaving `#292` untriaged).

Implementation guidance:

- `crates/cargo-swole/src/test.rs` is the sole caller of `cargo_config2` (`clippy_driver`, `shared_args`, and `build` around lines 791, 888-916, and 1015-1067), using it for:
  - locating `rustc` (and any `RUSTC_WRAPPER` / `build.rustc`) for `--print sysroot`,
  - checking `build.rustc-workspace-wrapper` (from `.cargo/config.toml` hierarchy plus `RUSTC_WORKSPACE_WRAPPER` and `CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER`) so `shared_args` (`test.rs:911`) preserves its refusal to silently replace a caller's configured workspace wrapper unless `--no-clippy` is passed (add a test covering this refusal),
  - reading the host triple (`rustc -vV` `host:`),
  - resolving `build.target` (including `host-tuple`) from `.cargo/config.toml` hierarchy + `CARGO_BUILD_TARGET` + `--target`,
  - resolving `target.<triple>.runner` and `target.'cfg(..)'.runner` (plus `CARGO_TARGET_<TRIPLE>_RUNNER`), honoring Cargo's ancestor config-file merge order and target-spec `cfg` evaluation.
- Replace those lookups with focused helpers over `toml` (already a dependency of `cargo-swole`) and `rustc --print cfg` / `cargo::probe` where needed, keeping the exact error messages and `--config` refusal checks (`cargo::configured_cli`) intact.
- Remove `cargo-config2` from `crates/cargo-swole/Cargo.toml` and `Cargo.lock`, run `just ci`, and verify `mbx analyze` / `cargo build --timings` shows `cargo-config2` gone from the cold build graph.

## Required

- [Fuse clippy into test builds in justfile and CI](/quest/m0/ci-clippy-fusion.md) - completes the first half of `#292` before this quest closes it

## Closes

- [#292](https://github.com/kixel-ai/swole/issues/292)
