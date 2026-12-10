# [S] swole check: compile and lint using swole test's exact build without running tests

## Goal

Add `swole check` (`cargo swole check`) on Linux, macOS, and Windows to compile and lint a Cargo workspace using `swole test`'s exact build configuration (fused `clippy-driver`, warnings denied, `line-tables-only` debuginfo, debugless `build-override`, benches and examples alongside `--tests` honoring `[lib]`/`[[bin]]` `test = false`, and the same Linux workspace path-remapping rule) via `cargo test --no-run` (or `cross test --no-run` with `--cross`) without executing test binaries. When `swole check` invokes Cargo, the following `swole test` with matching build flags and cache mode recompiles nothing and reuses `target/` and `mbx` directly; on native Linux, `swole check` first checks a build-only pre-build package cache read-only and skips Cargo when a recorded `swole test` build of the exact request still holds (pass `--no-cache` to bypass the pre-build cache and warm `target/` even on a cache hit).

Non-goals: `swole build`; metadata-only `cargo check` wrapping (for linkerless cross-targets); executing tests or doctests (`--doc` stays rejected); writing new pre-build cache entries (which require listing test binaries).

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`), superseding the `swole check` half of the 2026-11-28 decision in [quest/m0/test/README.md](/quest/m0/test/README.md) (which rejected metadata-only `cargo check` because `--emit=metadata` missed `swole test`'s `--emit=metadata,link` cache keys; `swole build` stays rejected):

- ✅ Goal: add top-level `swole check` (`cargo swole check`) running `swole test`'s exact `--emit=metadata,link` build without executing tests, so checking reuses and warms `swole test`'s `target/` and `mbx` cache keys (rejected: exposing `--no-run` on `swole test` instead of a top-level verb; dropping `swole check`).
- ✅ CLI syntax: `swole check [--no-clippy] [--allow-warnings] [--no-cache] [--cross] [-- cargo test args...]`, matching `swole test` and every other `swole` subcommand so typos in `swole` options fail loudly (rejected: passing unrecognized bare Cargo flags without `--`).
- ✅ Pre-build cache: reuse `swole test`'s pre-build package cache (`crates/cargo-swole/src/test/packages.rs`) read-only on native Linux to skip Cargo when a recorded build of the exact request still holds (with `--no-cache` to bypass and force a Cargo warm-up), never executing test binaries to record new entries (rejected: always invoking `cargo test --no-run` without checking `packages.rs`).
- ✅ Host platforms: support `swole check` on Linux, macOS, and Windows by factoring the Cargo build-flag and target-selection helper out of Unix-only test execution (rejected: gating `swole check` on `#[cfg(unix)]` alongside `swole test`).
- ✅ Milestone: place in `quest/m0/test/` requiring `all-targets` and `build-profile` so `swole check` ships with `swole test`'s epic wrap-up and consumer adoption (rejected: placing outside `quest/m0/test/`).

Implementation guidance:

- Extract a cross-platform `BuildConfig` (taking only the build-affecting fields: `clippy`, `allow_warnings`, `cross`, `remap`, and `cargo` args) and shared Cargo command builder from `crates/cargo-swole/src/test.rs` so `swole check` and `swole test` produce byte-for-byte identical `rustc` invocations and `mbx` compile cache keys:
  - Target selection from [all-targets](/quest/m0/test/all-targets.md), `clippy-driver` + `build.warnings = "deny"`, and `dev`/`test` `line-tables-only` + `build-override.debug = false` from [build-profile](/quest/m0/test/build-profile.md).
  - Workspace path remapping (`cargo::add_rustflags` and `cargo::unused_rpaths` on native Linux when no target runner is configured for the host triple): both commands follow the exact same `remap` rule, enabling it when caching is on (default native Linux without `--no-cache` or `--cross`; for `swole test`, also requiring its sandboxed/cached mode `options.caches()`) and omitting it under `--no-cache` so `swole check --no-cache` followed by `swole test --no-cache` sends identical `CARGO_ENCODED_RUSTFLAGS`.
  - Keep test-execution-only fields (`sandbox`, `strict`, `timeout`, `ignored`, `warp`, `shuffle`, `jobs`, `filters`, and `configured_env` scrubbing for sandboxed launch environments) out of `BuildConfig`.
- Separate pre-build package cache keys from test-execution settings in `crates/cargo-swole/src/test/cache.rs` and `crates/cargo-swole/src/test/packages.rs`:
  - Bump `packages::SCHEMA` one step past whatever version is on `main` (past `swole-test-pkg-v3` from `elf-digest`, so `swole-test-pkg-v4`) and key `package_key` solely on build inputs (`schema` plus `packages::Request`'s `vars` and `env`), leaving test-execution settings (`cpu`, `io_uring`, `preload`, `timeout_ns`, `ignored`) in batch keys only.
  - Skip `packages` read/write in `swole test` when `--ignored` is passed (still caching batches) so recorded package manifests always hold the default non-ignored test list while remaining shareable across any `--timeout`, host `io_uring` capability, or preload digest.
  - Give `packages::lookup` a read-only build-cache entry point that opens `TaskCache` + `Roots` directly without calling `preload::test()` or `cache::io_uring()`.
- Dispatch `"check"` in `crates/cargo-swole/src/lib.rs` on all supported targets (Linux, macOS, Windows) rather than inside `#[cfg(unix)]`, and document `swole check` in top-level `USAGE` and `docs/reference.md`.
- Parse `swole check` options (`--no-clippy`, `--allow-warnings`, `--no-cache`, `--cross`, and `-- <cargo args>...`):
  - Refuse `--doc` (doc tests are outside the shared `swole test` compile path) and trailing `-- <test-binary-args>` (no test binaries run); require `--target` when `--cross` is passed.
  - Accept `--no-run` idempotently and omit it when constructing `packages::Request` so `swole check -- <args>` and `swole test -- <args>` produce the same build-cache key.
- On native Linux when `--no-cache` and `--cross` are not set, look up `packages::Request` read-only via the build-only cache key. If every recorded package still holds, print a concise cache-hit status (noting Cargo was skipped and `--no-cache` forces a rebuild) and exit 0 without spawning Cargo.
- Otherwise run `cargo test --no-run` (or `cross test --no-run` with `--cross`) with the shared `BuildConfig`, inheriting stdio directly (no `__capture` target runner, no sandbox, no preload, no test execution).
- Cover with tests:
  - Running `swole check` followed by `swole test` (both default and with `--no-cache`) on a fixture workspace recompiles zero workspace crates.
  - `swole check` catches clippy warnings (with warnings denied by default), honors `--no-clippy` and `--allow-warnings`, and lints benches and examples while honoring `[lib] test = false` without running any test or bench binary (including one that panics/aborts if executed).
  - On native Linux, after `swole test` (including with a non-default `--timeout`) records a passing build in the pre-build cache, `swole check` skips Cargo on the unchanged workspace and reruns Cargo after a source edit or with `--no-cache`.
  - Unknown flags before `--`, `--doc`, trailing `-- <args>`, and `--cross` without `--target` fail loudly with actionable messages.

## Required

- [Default swole test to compiling benches and examples alongside --tests while running only tests](/quest/m0/test/all-targets.md) - shares default target selection honoring `test = false`
- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m0/test/build-profile.md) - shares `dev`/`test` profile debuginfo and `build-override` defaults
