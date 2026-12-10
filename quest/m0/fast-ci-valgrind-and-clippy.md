# [S] Move Valgrind tests to nightly/release and eliminate double clippy on host and Windows

## Goal

Cut local `just ci` and post-merge `check.yml` wall and CPU time by moving slow Valgrind-backed integration tests out of the default hot test path into a nightly/release lane (and explicit `just test-valgrind` recipe), and fusing `clippy-driver` + `CARGO_BUILD_WARNINGS=deny` into `cargo test` so host Linux, macOS, and Windows compile the workspace once instead of twice.

Non-goals: dropping Valgrind coverage from scheduled/release verification, removing `cargo-config2` from the dependency graph (the second half of [kixel-ai/swole#292](https://github.com/kixel-ai/swole/issues/292)), or collapsing `cargo-swole`'s 12 test/bin targets (tracked in [kixel-ai/swole#290](https://github.com/kixel-ai/swole/issues/290)).

## Plan

Today every local `just ci` and post-merge `.github/workflows/check.yml` run double-compiles the workspace and blocks on slow Valgrind-spawning integration suites:
- In `justfile`, `just ci` runs `just check` (calling `just clippy`: `cargo clippy --locked --workspace --all-targets -- -D warnings`) followed by `just test` (`cargo test --locked --workspace --all-targets`), compiling every target twice.
- In `.github/workflows/check.yml`, both the `macos` job (`just clippy` then `just test`) and `windows` job (`cargo clippy --locked --workspace --all-targets -- -D warnings` then `cargo test --locked --workspace --all-targets`) likewise compile the workspace twice.
- `just test` runs Valgrind-backed integration tests (`bench`, `inspect`, `run`, ~55s+ on CI and heavy CPU on shared hosts) on every local pre-push.

Implementation guidance:

- Eliminate double `clippy` + `test` compiles on host Linux, macOS, and Windows (addresses the clippy-fusion half of [kixel-ai/swole#292](https://github.com/kixel-ai/swole/issues/292)):
  - Fuse `RUSTC_WORKSPACE_WRAPPER=clippy-driver` + `CARGO_BUILD_WARNINGS=deny` into the test pass (`just ci` / `just test`, and `macos`/`windows` jobs in `.github/workflows/check.yml`) while preserving `build.rs` warning failure checks (`warning: cargo-swole@`) and `--all-targets` lint coverage (keeping standalone `just clippy` working without causing a second compile in `just ci`).
- Move slow Valgrind-backed integration tests out of default `just ci` / pre-push into a scheduled nightly/release workflow and an explicit `just test-valgrind` recipe:
  - Keep fast unit and non-Valgrind integration tests in default `just test` / `just ci`, and mark or filter Valgrind-spawning suites so they run via `just test-valgrind` locally on demand and on scheduled nightly + release workflows (and on `main` post-merge when Valgrind/sim files change, if cheap).
- Measure before and after `just ci` wall time and CPU-seconds on Linux, and verify warnings still fail on Linux, macOS, and Windows and `just test-valgrind` passes in full.

## Related

- [swole test: configless deterministic Rust test runner](/quest/m0/test/README.md) - parallel test execution and cross-host caching bridge ahead of `vango`
- [Audit build and CI cost](/quest/m2/audit-cost.md) - tracks CI wall time across platforms
