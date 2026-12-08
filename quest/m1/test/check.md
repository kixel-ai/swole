# [S] swole check: compile and lint using swole test's exact build without running tests

## Goal

Add `swole check` (`cargo swole check`) on Linux, macOS, and Windows to compile and lint a Cargo workspace using `swole test`'s exact build configuration (fused `clippy-driver`, warnings denied, `line-tables-only` debuginfo, debugless `build-override`, benches and examples alongside `--tests` honoring `[lib]`/`[[bin]]` `test = false`, and Linux workspace path remapping) via `cargo test --no-run` (or `cross test --no-run` with `--cross`) without executing test binaries, so checking warms `target/` and `mbx` with zero recompilation on the following `swole test`. On native Linux, `swole check` checks `swole test`'s pre-build package cache read-only and skips Cargo when a recorded build of the exact request already holds (unless `--no-cache` is passed).

Non-goals: `swole build`; metadata-only `cargo check` wrapping (for linkerless cross-targets); executing tests or doctests (`--doc` stays rejected); writing new pre-build cache entries (which require listing test binaries).

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`), superseding the `swole check` half of the 2026-11-28 decision in [quest/m1/test/README.md](/quest/m1/test/README.md) (which rejected metadata-only `cargo check` because `--emit=metadata` missed `swole test`'s `--emit=metadata,link` cache keys; `swole build` stays rejected):

- ✅ Goal: add top-level `swole check` (`cargo swole check`) running `swole test`'s exact `--emit=metadata,link` build without executing tests, so checking reuses and warms `swole test`'s `target/` and `mbx` cache keys (rejected: exposing `--no-run` on `swole test` instead of a top-level verb; dropping `swole check`).
- ✅ CLI syntax: `swole check [--no-clippy] [--allow-warnings] [--no-cache] [--cross] [-- cargo test args...]`, matching `swole test` and every other `swole` subcommand so typos in `swole` options fail loudly (rejected: passing unrecognized bare Cargo flags without `--`).
- ✅ Pre-build cache: reuse `swole test`'s pre-build package cache (`crates/cargo-swole/src/test/packages.rs`) read-only on native Linux to skip Cargo when a recorded build of the exact request still holds (with `--no-cache` to bypass), never executing test binaries to record new entries (rejected: always invoking `cargo test --no-run` without checking `packages.rs`).
- ✅ Host platforms: support `swole check` on Linux, macOS, and Windows by factoring the Cargo build-flag and target-selection helper out of Unix-only test execution (rejected: gating `swole check` on `#[cfg(unix)]` alongside `swole test`).
- ✅ Milestone: place in `quest/m1/test/` requiring `all-targets` and `build-profile` so `swole check` ships with `swole test`'s epic wrap-up and consumer adoption (rejected: placing outside `quest/m1/test/`).

Implementation guidance:

- Extract the cross-platform `swole test` build-setup logic (target selection from [all-targets](/quest/m1/test/all-targets.md), `clippy-driver` + `build.warnings = "deny"`, `dev`/`test` `line-tables-only` and `build-override.debug = false` from [build-profile](/quest/m1/test/build-profile.md), and on native Linux without a configured runner, `cargo::add_rustflags` workspace path remapping and `cargo::unused_rpaths`) so `swole check` and `swole test` construct the exact same `rustc` invocation and `mbx` compile cache keys.
- Dispatch `"check"` in `crates/cargo-swole/src/lib.rs` on all supported targets (`Linux`, `macOS`, `Windows`) rather than inside `#[cfg(unix)]`, and document `swole check` in top-level `USAGE` and `docs/reference.md`.
- Parse `swole check` options (`--no-clippy`, `--allow-warnings`, `--no-cache`, `--cross`, and `-- <cargo args>...`):
  - Refuse `--doc` (doc tests are outside the shared `swole test` compile path) and trailing `-- <test-binary-args>` (no test binaries run); require `--target` when `--cross` is passed.
  - Accept `--no-run` idempotently (or omit it when constructing `packages::Request`) so `packages::Request` for `swole check -- <args>` matches `swole test -- <args>`.
- On native Linux when `--no-cache` and `--cross` are not set, construct `packages::Request` with the same inputs as `swole test` and check `packages::lookup` read-only (treating a missing/unavailable Linux cache probe as a miss rather than an error, and needing no preload or batch lookup). If every recorded package still holds, print a concise cache-hit status and exit 0 without spawning Cargo.
- Otherwise run `cargo test --no-run` (or `cross test --no-run` with `--cross`) with the shared build flags and Cargo arguments, inheriting stdio directly (no `__capture` target runner, no sandbox, no preload, no test execution).
- Cover with tests:
  - Running `swole check` followed by `swole test` on a fixture workspace recompiles zero workspace crates (verified via Cargo freshness or compilation count).
  - `swole check` catches clippy warnings (with warnings denied by default), honors `--no-clippy` and `--allow-warnings`, and lints benches and examples while honoring `[lib] test = false` without running any test or bench binary (including one that panics/aborts if executed).
  - On native Linux, after `swole test` records a passing build in the pre-build cache, `swole check` skips Cargo on the unchanged workspace and reruns Cargo after a source edit or with `--no-cache`.
  - Unknown flags before `--`, `--doc`, trailing `-- <args>`, and `--cross` without `--target` fail loudly with actionable messages.

## Required

- [Default swole test to compiling benches and examples alongside --tests while running only tests](/quest/m1/test/all-targets.md) - shares default target selection honoring `test = false`
- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m1/test/build-profile.md) - shares `dev`/`test` profile debuginfo and `build-override` defaults
