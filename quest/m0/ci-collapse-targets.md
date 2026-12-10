# [S] Collapse cargo-swole test and wrapper binary targets

## Goal

Set `test = false` on both thin `[[bin]]` wrappers (`swole` and `cargo-swole`) in `crates/cargo-swole/Cargo.toml` and merge `crates/cargo-swole/tests/`'s six separate integration test binaries (`run.rs`, `bench.rs`, `inspect.rs`, `scaling.rs`, `bisect.rs`, `test.rs`) into one `crates/cargo-swole/tests/integration.rs` binary with submodules, cutting dev/test compile and link CPU without dropping any test coverage.

Non-goals: dropping `crates/swole`'s native benchmark fixture smoke test from `just test` unless equivalent coverage is preserved; changing `crates/cargo-swole`'s public CLI or test assertions.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`, [#290](https://github.com/kixel-ai/swole/issues/290)): ✅ import `#290` into `m0` alongside clippy fusion and parallel preload builds as a permanent local and CI build-CPU win (rejected: leaving `#290` untriaged as an open issue).

Implementation guidance:

- In `crates/cargo-swole/Cargo.toml`, set `test = false` on both thin `[[bin]]` targets (`src/bin/swole.rs` and `src/bin/cargo-swole.rs`), eliminating two redundant binary test links (~7.5 s measured on `nixos`). Confirm neither wrapper contains `#[test]` functions.
- Collapse the six top-level integration test crates in `crates/cargo-swole/tests/` (`run.rs`, `bench.rs`, `inspect.rs`, `scaling.rs`, `bisect.rs`, `test.rs`, three of which contain only a single test) into one `crates/cargo-swole/tests/integration.rs` declaring `mod common; mod run; mod bench; mod inspect; mod scaling; mod bisect; mod test;` (adjusting `#[cfg(...)]` gates and `common` imports cleanly so Linux/macOS/Windows all compile with zero dead-code warnings).
- Coordinate with [bench-test-core-leases](/quest/m0/bench-test-core-leases.md): if both touch `tests/bench.rs` and `tests/run.rs`, preserve the cross-process bench lock cleanly across modules.
- Update any test-invocation references in `justfile`, `docs/`, or `quest/` (such as `cargo test --test ...` commands if any) and measure before/after `cargo test --locked --workspace --all-targets --no-run` wall and compiler CPU time in the PR body.

## Closes

- [#290](https://github.com/kixel-ai/swole/issues/290)

## Related

- [Bound concurrent live core leases across cargo-swole's bench integration tests](/quest/m0/bench-test-core-leases.md) - touches the same integration test modules (`bench` and `run`)
- [Fuse clippy into test builds in justfile and CI](/quest/m0/ci-clippy-fusion.md) - companion `m0` CI/build speedup
- [Parallelize and cache cargo-swole/build.rs preload builds](/quest/m0/ci-parallel-preloads.md) - companion `m0` CI/build speedup
