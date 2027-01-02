# [M] Rewrite libtest parser, test-cache planner, Cargo/compare pure logic, and TOML/semver parsers in Rattle

## Goal

Move all pure planning, parsing, and cache-classification logic of `swole test`, `swole check`, `cargo.rs`, and `compare.rs` (`src/test/libtest.rs`, pure halves of `src/test/cache.rs`, `src/test/packages.rs`, `src/cargo/prune.rs`, `src/cargo/test_targets.rs`, `src/compare.rs`, and `src/inputs.rs`) — plus a full TOML 1.1 parser and proven semver parser replacing the `toml` and `semver` Rust crates — into a proven native Rattle crate `rattle/swole_planner`, materialized into `cargo-swole` via `snek rs materialize` with superseded Rust code deleted.

Non-goals: adding new Cargo feature-unification or resolver heuristics in `cargo.rs`/`compare.rs` (kept frozen per the 2026-12-27 decision — port existing behavior verbatim); porting subprocess execution (`cargo`/`git`/`rustc`), Linux sandboxing, or HTTP `mbx-cache` I/O (handled in Wave 3).

## Plan

1. **Create `rattle/swole_planner` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `test/libtest.rs` streaming state machine (`Parser::feed`, ANSI stripping, nested harness detection, `MAX_KEPT = 1 MiB` failure-capture cap proven bounded under `fallible_allocations`).
   - Port pure cache/input logic (`test/cache.rs` `Key`/`Roots`/`classify`, `test/packages.rs` `depinfo_paths`/`builds`, `inputs.rs` `Env::hash`/`Roots`/`Units::note` path-placeholder normalization `${workspace}`/`${target}`/`${cargo_registry}`).
   - Port pure Cargo/compare selection and manifest logic (`cargo/prune.rs`, `cargo/test_targets.rs`, `compare.rs` `parse`/`select`/`activated`/`unified`/`retarget`/`rebase`/`table`), using `rattle/swole_protocol`'s proven JSON parser for `cargo metadata` and Cargo JSON build messages.
   - Implement a **full TOML 1.1-compliant** proven Rattle parser (matching Cargo 1.98.1 and locked `toml = "1.2.3+spec-1.1.0"`, covering full user `Cargo.toml` manifests including `[package.metadata]`, `rust-toolchain.toml`, `.cargo/config.toml`, `include` files, and `--config` key-value overrides at `cargo.rs:1453,1524,1866,1989`) validated against the standard `toml-test` **1.1** conformance corpus, plus a proven semver version/comparator parser, eliminating runtime dependence on the `toml` and `semver` crates.
2. **Materialize & cut over:**
   - Emit via `mir2rs`, route `crates/cargo-swole/src/{test,cargo,compare,inputs}*` through `swole_planner`, drop `toml` and `semver` from `crates/cargo-swole/Cargo.toml` (once no Rust callers remain), and delete superseded Rust modules.
3. **Verify:**
   - All `compare/test.rs`, `compare/manifest_test.rs`, `cargo/manifest_test.rs`, `inputs/test.rs`, `toml-test` conformance suite, and `tests/integration/{test,check,run}.rs` suites pass identically; `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci` pass.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [rattle-protocol-fingerprint-and-cli](/quest/m4/rattle-protocol-fingerprint-and-cli.md) - supplies shared proven JSON parser for `cargo metadata` and build messages
