# [XS] Honor --target-dir in swole test cache roots

## Goal

`swole test -- --target-dir <dir>` resolves the build's effective target directory for cache roots (whether inside or outside the workspace), so builds record and replay cleanly just like default and `CARGO_TARGET_DIR` runs. Non-goal: changing how `swole test` keys Cargo arguments or supporting non-Cargo build directories.

## Plan

Decided 2026-12-06 (maintainer, `/quest-import`): ✅ teach `layout()` in `crates/cargo-swole/src/test.rs` to resolve `--target-dir` from Cargo's arguments (matching `cargo::sim_workspace`) so both in-workspace and out-of-workspace `--target-dir` builds record and replay cleanly (rejected: refusing `--target-dir` when caching; closing as fail-closed; dropping).

Culprit: `layout()` in `crates/cargo-swole/src/test.rs:940-963` (introduced in `b2a5f3f`) queries `cargo metadata --no-deps --format-version 1` forwarding only `--manifest-path`, without forwarding `--config` or resolving `--target-dir` from `cargo` args, unlike `cargo::sim_workspace` (`crates/cargo-swole/src/cargo.rs:709-723`, which calls `cargo::workspace` at `crates/cargo-swole/src/cargo.rs:1536-1560`).

Implementation guidance:

- Share one workspace/target-dir resolver in `crates/cargo-swole/src/cargo.rs` (un-gating `sim_workspace` / extracting `cargo::workspace_layout`) instead of duplicating `layout()` in `test.rs`: `cargo::workspace` already forwards `--manifest-path` and `--config` to `cargo metadata` (covering `CARGO_TARGET_DIR` and `--config build.target-dir=...`), and `sim_workspace` already checks `arg_value(args, "--target-dir")` (verify Cargo's repeated `--target-dir` semantics too).
- Resolve relative `--target-dir` values to an absolute path against `dir` inside the shared resolver (note `test.rs:422` passes `dir = Path::new(".")`, so resolve via `std::env::current_dir()?.join(dir).join(target)` or canonicalized `dir`; a relative path fails `Roots::in_workspace` at `crates/cargo-swole/src/test/packages.rs:487-490`, since `workspace` from `cargo metadata` is absolute).
- Confirm `packages::record` / `packages::lookup` and target-dir pre-creation (in [kixel-ai/swole#240](https://github.com/kixel-ai/swole/pull/240), if landed) all receive the effective target directory cleanly, both when the custom target dir already exists and when it is freshly created inside the workspace.
- Add tests in `crates/cargo-swole/tests/test.rs` covering: (a) `swole test -- --target-dir <in-workspace-dir>` records its build and replays on the second run without printing `changed while this one built`, (b) `--target-dir <outside-workspace-dir>` also records and replays cleanly, and (c) `--config build.target-dir=<in-workspace-dir>` resolves the effective target directory.

## Closes

- [#245](https://github.com/kixel-ai/swole/issues/245)

## Related

- [Record a fresh checkout's first swole test build](/quest/m1/test/cache-first-build-recording.md) - both touch `swole test` cache setup in `crates/cargo-swole/src/test.rs:406-425`, and its target-dir pre-creation (in [kixel-ai/swole#240](https://github.com/kixel-ai/swole/pull/240)) must create the effective target directory
