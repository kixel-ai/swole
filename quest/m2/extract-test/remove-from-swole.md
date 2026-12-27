# [M] Remove swole test, swole check, and mbx from cargo-swole

## Goal

`cargo-swole` ships only the benchmarking CLI (`sim`, `bench`, `inspect`, `list`, `fingerprint`, `doctor`, `skill`), with `swole test`, `swole check`, `mbx`, the test preload, test-only Unix dependencies, and `doctor`'s test sandbox checks removed.

## Plan

Decided 2026-12-27 (maintainer, `/quest-plan`): ✅ remove `swole test` and `swole check` from `cargo-swole` once the standalone test-runner repository exists and `moq-dev/kodecs` migrates off `swole test` (rejected: keeping as undocumented internal subcommands; splitting into an internal workspace binary in this repo).

Breaking CLI/schema change (`feat!:` for `release-plz`):

- Move `selectors` (and the helpers it needs) from `crates/cargo-swole/src/cargo/test_targets.rs` into `crates/cargo-swole/src/cargo/prune.rs` or `crates/cargo-swole/src/cargo.rs` before deleting `test_targets.rs`, because `prune.rs::same_features` calls `test_targets::selectors` to verify `cargo tree` feature agreement when narrowing benchmark builds.
- Delete `crates/cargo-swole/src/test.rs`, `crates/cargo-swole/src/test/`, `crates/cargo-swole/src/check.rs`, `crates/cargo-swole/src/mbx.rs`, `crates/cargo-swole/src/cargo/test_targets.rs`, `cargo::test_profile_defaults` in `crates/cargo-swole/src/cargo.rs` (only called by `test.rs` and `check.rs`, and the only caller of `check::targets`), and the `test`/`check`/`__granted`/`__batch`/`__sandbox` dispatch arms in `crates/cargo-swole/src/lib.rs` and `crates/cargo-swole/src/cargo.rs`.
- Delete test-only preload sources (`preload_test.rs`, `test_interpose.rs`, `test_shim.rs`, `pinned.rs`) and their build targets from `crates/cargo-swole/build.rs`, `crates/cargo-swole/src/preload.rs`, and `crates/cargo-swole/Cargo.toml`'s `cargo-shear` ignore list.
- Drop test-only dependencies from `crates/cargo-swole/Cargo.toml`: `landlock`, `mbx-cache-protocol`, `ureq`, and `memchr`. Move `memmap2` from `[target."cfg(unix)".dependencies]` into `[target.'cfg(all(target_os = "linux", target_arch = "x86_64"))'.dependencies]` beside `iced-x86` (SwoleSim's production code in `loader.rs`, `mem.rs`, `state.rs`, `signal.rs`, and `symbols.rs` uses `memmap2`; if `crates/swolesim` has already been extracted by then, drop `memmap2` from `cargo-swole` altogether). Keep `blake3` (used by `swolesim`, `inputs.rs`, and `bench.rs`).
- Remove `test_sandbox` and `test_io_uring` checks from `crates/cargo-swole/src/doctor.rs` and bump doctor `schema_version` from `4` to `5`.
- Delete `crates/cargo-swole/tests/integration/test.rs`, `crates/cargo-swole/tests/integration/test/`, `crates/cargo-swole/tests/integration/check.rs`, and `crates/cargo-swole/tests/integration/common/mbx.rs`.
- Remove `swole test`, `swole check`, and `mbx` sections from `docs/reference.md`, `AGENTS.md`, and `/quest/m2/fast-linker.md` (if still open).
- Verify `just ci` passes and `cargo deny` / `cargo shear` are clean.

## Required

- [split-repo](/quest/m2/extract-test/split-repo.md) - the standalone test runner repository must exist first

## Waiting

- moq-dev/kodecs: migrate `just/gate.just` and `flake.nix` off `swole test` to the standalone test runner so removing `swole test` breaks no active consumer
