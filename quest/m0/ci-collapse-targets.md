# [S] Collapse cargo-swole test and wrapper binary targets

## Goal

Set `test = false` and `bench = false` on both thin `[[bin]]` wrappers (`swole` and `cargo-swole`) in `crates/cargo-swole/Cargo.toml`, update `just test` and `.github/workflows/check.yml`'s `windows` job so target selection honors those opt-outs while still compiling and running `crates/swole`'s fixture benches, and merge all eight top-level integration test targets in `crates/cargo-swole/tests/` (`bench.rs`, `bisect.rs`, `etw.rs`, `inspect.rs`, `run.rs`, `scaling.rs`, `test.rs`, `windows.rs`) into one `crates/cargo-swole/tests/integration/main.rs` binary with submodules, cutting dev/test compile and link CPU without dropping any test coverage.

Non-goals: dropping `crates/swole`'s native benchmark fixture smoke test from `just test` unless equivalent coverage is preserved; changing `crates/cargo-swole`'s public CLI or test assertions.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`, [#290](https://github.com/kixel-ai/swole/issues/290)): ✅ import `#290` into `m0` alongside clippy fusion and parallel preload builds as a permanent local and CI build-CPU win (rejected: leaving `#290` untriaged as an open issue).

Implementation guidance:

- In `crates/cargo-swole/Cargo.toml`, set `test = false` and `bench = false` on both thin `[[bin]]` targets (`src/bin/swole.rs` and `src/bin/cargo-swole.rs`), confirming neither wrapper contains `#[test]` functions. Because `cargo test --all-targets` ignores `test = false` and still builds test harnesses for both wrapper binaries, update `justfile` (`just test`), `.github/workflows/check.yml`'s `windows` job, and the before/after timing command to use `--tests --benches --examples` (matching swole test's default target selection so `test = false` / `bench = false` opt-outs are actually honored and the two redundant wrapper test links are eliminated, while `crates/swole/benches/*` still compile, lint, and run natively).
- Collapse all remaining top-level integration test targets in `crates/cargo-swole/tests/` into one Cargo integration test target at `crates/cargo-swole/tests/integration/main.rs` with submodules moved under `crates/cargo-swole/tests/integration/` (rather than leaving sibling `tests/*.rs` files at the top level, which Cargo auto-discovers as separate binaries unless `autotests = false` is set). Keep any surviving Windows integration module `#[cfg(windows)]`-gated so Linux and macOS do not link extra empty libtest binaries, move helper directories (`common/`, `inspect/`, `test/`, `windows/`) and fix `mod common;` / `#[path = "common/mbx.rs"]` imports cleanly so Linux, macOS, and Windows compile with zero dead-code warnings.
- Requires [simplify-cores-and-timing](/quest/m0/prune/simplify-cores-and-timing.md) first: replacing `cores.rs`'s all-core deadlock refusal with a simple `flock` serializes live `swole bench` tests across `bench` and `run` modules cleanly without a separate test-only lock.
- Update any test-invocation references in `justfile`, `docs/`, or `quest/` (such as `cargo test --test ...` commands if any) and measure before/after `just test --no-run` (and `cargo test --locked --workspace --tests --benches --examples --no-run`) wall and compiler CPU time in the PR body.

## Required

- [Replace core leasing with simple flock + pin and replace A/A timing floors with 95% CI + 2% threshold](/quest/m0/prune/simplify-cores-and-timing.md) - removes `cores.rs`'s all-core deadlock refusal so live `swole bench` tests serialize safely inside one integration binary

## Closes

- [#290](https://github.com/kixel-ai/swole/issues/290)

## Related

- [Fuse clippy into test builds in justfile and CI](/quest/m0/ci-clippy-fusion.md) - companion `m0` CI/build speedup
