# [XS] Honor --target-dir in swole test cache roots

## Goal

`swole test -- --target-dir <dir>` resolves the build's effective target directory for cache roots (whether inside or outside the workspace), so builds record and replay cleanly just like default and `CARGO_TARGET_DIR` runs. Non-goal: changing how `swole test` keys Cargo arguments or supporting non-Cargo build directories.

## Plan

Decided 2026-12-06 (maintainer, `/quest-import`): ✅ teach `layout()` in `crates/cargo-swole/src/test.rs` to resolve `--target-dir` from Cargo's arguments (matching `cargo::sim_workspace`) so both in-workspace and out-of-workspace `--target-dir` builds record and replay cleanly (rejected: refusing `--target-dir` when caching; closing as fail-closed; dropping).

Culprit: `layout()` in `crates/cargo-swole/src/test.rs:940-963` (introduced in `b2a5f3f`) queries `cargo metadata --no-deps --format-version 1` without checking `--target-dir` in `cargo` args, unlike `cargo::sim_workspace` (`crates/cargo-swole/src/cargo.rs:718-721`).

Implementation guidance:

- Expose `cargo::target_dir(args)` (or reuse `cargo::arg_value(args, "--target-dir")` at `crates/cargo-swole/src/cargo.rs:1930-1944`, checking whether Cargo accepts repeated `--target-dir` flags and handling `--target-dir <dir>` and `--target-dir=<dir>` before `--`).
- In `crates/cargo-swole/src/test.rs:940-963` (`layout()`), when `--target-dir` is given, resolve it as an absolute path against `dir` (note `test.rs:422` passes `dir = Path::new(".")`, so resolve via `std::env::current_dir()?.join(dir).join(target)` or canonicalized `dir`; a relative path would fail `Roots::in_workspace` at `crates/cargo-swole/src/test/packages.rs:487-490`, since `workspace` from `cargo metadata` is absolute). Keep `cargo metadata`'s `target_directory` when `--target-dir` is absent (which already honors `CARGO_TARGET_DIR` and `--config`).
- Confirm `packages::record` / `packages::lookup` and `settle()` (from [kixel-ai/swole#240](https://github.com/kixel-ai/swole/pull/240), if landed) all receive the effective target directory cleanly, both when the custom target dir already exists and when it is freshly created inside the workspace.
- Add tests in `crates/cargo-swole/tests/test.rs` covering: (a) `swole test -- --target-dir <in-workspace-dir>` records its build and replays on the second run without printing `changed while this one built`, and (b) `--target-dir <outside-workspace-dir>` also records and replays cleanly.

## Closes

- [#245](https://github.com/kixel-ai/swole/issues/245)

## Related

- [Record a fresh checkout's first swole test build](/quest/m1/test/cache-first-build-recording.md) - touches `layout()` in `crates/cargo-swole/src/test.rs` and deferred `--target-dir` to [kixel-ai/swole#245](https://github.com/kixel-ai/swole/issues/245)
