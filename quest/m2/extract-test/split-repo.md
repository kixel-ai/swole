# [M] Split swole test and swole check into a standalone repository

## Goal

The deterministic, sandboxed, content-addressed Rust test runner (`swole test` and `swole check`) lives in its own standalone repository with its own CLI, README, Nix flake, and CI, and every downstream caller (starting with `moq-dev/kodecs`) has a filed migration issue pointing to it.

## Plan

Decided 2026-12-27 (maintainer, `/quest-plan`): ✅ extract `swole test` and `swole check` (~10.7k LOC + `landlock`, `mbx-cache-protocol`, `ureq`, `memchr`, and the 1.8k LOC test preload) into a standalone repository and remove them from `cargo-swole`, without blocking the `v0.4.0` announcement (rejected: splitting into an internal workspace binary in `kixel-ai/swole`; keeping inside `cargo-swole` and documenting publicly; leaving undocumented in `cargo-swole`).

What moves to the new repository:

- Runner sources: `crates/cargo-swole/src/test.rs`, `crates/cargo-swole/src/test/`, `crates/cargo-swole/src/check.rs`, `crates/cargo-swole/src/mbx.rs`, `crates/cargo-swole/src/cargo/test_targets.rs`, and the shared Cargo capture/invocation helpers needed by `test` and `check` (keep only what the test runner needs — do not copy `sim`, `bench`, `inspect`, or `swolesim`).
- Preload sources: `crates/cargo-swole/preload_test.rs`, `crates/cargo-swole/test_interpose.rs`, `crates/cargo-swole/test_shim.rs`, `crates/cargo-swole/pinned.rs`, `crates/cargo-swole/lock.rs`, and `build.rs`'s `test-preload.so` / `test-preload.dylib` compilation.
- Doctor checks: move `test_sandbox` and `test_io_uring` probes into the new runner's own `doctor` subcommand.
- Tests and docs: `crates/cargo-swole/tests/integration/test.rs`, `crates/cargo-swole/tests/integration/test/`, `crates/cargo-swole/tests/integration/check.rs`, `crates/cargo-swole/tests/integration/common/mbx.rs`, and the `Test` / `Check` sections of `docs/reference.md`.

Execution steps once the maintainer creates and names the target repository below:

1. Preserve relevant commit history via a filtered export (as `kixel-ai/rust2#1041` did when splitting `kixel-ai/swole`) or a clean initial import if history filtering is messy, then wire `Cargo.toml`, `flake.nix`, `justfile`, CI workflows, and a standalone `README.md` that positions the tool cleanly (local hermetic/cached testing works standalone; `mbx` remote cache and scheduler remain optional).
2. Verify its full test suite passes on Linux and macOS.
3. File migration issues in every downstream caller (confirmed: `moq-dev/kodecs` in `just/gate.just` and `flake.nix`; check `moq-dev/moq`, `moq-dev/moq.pro`, `kixel-ai/rind`, and `kixel-ai/rattle2` before closing).
4. Record the repository URL and filed downstream issue URLs in `/quest/m2/extract-test/remove-from-swole.md`.

## Waiting

- Maintainer (action): create the standalone GitHub repository for the extracted test runner (for example `kixel-ai/ktest`) and record its name here so this quest can push the initial tree and open downstream migration issues
