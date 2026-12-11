# [S] Collapse cargo-swole test and wrapper binary targets

## Goal

Set `test = false` and `bench = false` on both thin `[[bin]]` wrappers (`swole` and `cargo-swole`) in `crates/cargo-swole/Cargo.toml`, update `just test` and `.github/workflows/check.yml`'s `windows` job so target selection honors those opt-outs while still compiling and running `crates/swole`'s fixture benches, and merge all eight top-level integration test targets in `crates/cargo-swole/tests/` (`bench.rs`, `bisect.rs`, `etw.rs`, `inspect.rs`, `run.rs`, `scaling.rs`, `test.rs`, `windows.rs`) into one `crates/cargo-swole/tests/integration/main.rs` binary with submodules, cutting dev/test compile and link CPU without dropping any test coverage.

Non-goals: dropping `crates/swole`'s native benchmark fixture smoke test from `just test` unless equivalent coverage is preserved; changing `crates/cargo-swole`'s public CLI or test assertions.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`, [#290](https://github.com/kixel-ai/swole/issues/290)): ✅ import `#290` into `m0` alongside clippy fusion and parallel preload builds as a permanent local and CI build-CPU win (rejected: leaving `#290` untriaged as an open issue).

Implementation guidance:

- In `crates/cargo-swole/Cargo.toml`, set `test = false` and `bench = false` on both thin `[[bin]]` targets (`src/bin/swole.rs` and `src/bin/cargo-swole.rs`), confirming neither wrapper contains `#[test]` functions. Because `cargo test --all-targets` ignores `test = false` and still builds test harnesses for both wrapper binaries, update `justfile` (`just test`), `.github/workflows/check.yml`'s `windows` job, and the before/after timing command to use `--tests --benches --examples` (matching `quest/m0/test/all-targets.md`'s target selection so `test = false` / `bench = false` opt-outs are actually honored and the two redundant wrapper test links are eliminated, while `crates/swole/benches/*` still compile, lint, and run natively).
- Collapse all eight top-level integration test targets in `crates/cargo-swole/tests/` (`bench.rs`, `bisect.rs`, `etw.rs`, `inspect.rs`, `run.rs`, `scaling.rs`, `test.rs`, `windows.rs`) into one Cargo integration test target at `crates/cargo-swole/tests/integration/main.rs` with submodules moved under `crates/cargo-swole/tests/integration/` (rather than leaving sibling `tests/*.rs` files at the top level, which Cargo auto-discovers as separate binaries unless `autotests = false` is set). Keep `etw` and `windows` `#[cfg(windows)]`-gated so Linux and macOS do not link two extra empty libtest binaries, move helper directories (`common/`, `inspect/`, `test/`, `windows/`) and fix `mod common;` / `#[path = "common/mbx.rs"]` imports cleanly so Linux, macOS, and Windows compile with zero dead-code warnings.
- Requires [bench-test-core-leases](/quest/m0/bench-test-core-leases.md) first: merging `bench.rs` and `run.rs` into one libtest process causes their live `swole bench` tests to run concurrently within a single `just ci`, which would hit `cores.rs`'s all-core deadlock refusal on small hosts without the shared cross-process bench lock.
- Update any test-invocation references in `justfile`, `docs/`, or `quest/` (such as `cargo test --test ...` commands if any) and measure before/after `just test --no-run` (and `cargo test --locked --workspace --tests --benches --examples --no-run`) wall and compiler CPU time in the PR body.

## Required

- [Bound concurrent live core leases across cargo-swole's bench integration tests](/quest/m0/bench-test-core-leases.md) - serializes live `swole bench` runs across `bench` and `run` modules before merging them into one test binary

## Closes

- [#290](https://github.com/kixel-ai/swole/issues/290)

## Related

- [Fuse clippy into test builds in justfile and CI](/quest/m0/ci-clippy-fusion.md) - companion `m0` CI/build speedup
- [Parallelize and cache cargo-swole/build.rs preload builds](/quest/m0/ci-parallel-preloads.md) - companion `m0` CI/build speedup
