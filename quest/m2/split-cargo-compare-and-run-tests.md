# [S] Split cargo.rs, compare.rs, and tests/integration/run.rs into focused submodules

## Goal

Decompose the three largest remaining un-split monoliths—`crates/cargo-swole/src/cargo.rs` (3,997 LOC), `crates/cargo-swole/src/compare.rs` (2,198 LOC), and `crates/cargo-swole/tests/integration/run.rs` (6,403 LOC)—into cohesive, focused submodules matching `split-bench-module` and `split-swolesim-dispatch`, with zero behavior, CLI, or test coverage changes.

Non-goals: adding new Cargo resolver/feature-unification heuristics, changing `sim` or `compare` behavior, or dropping/weakening any unit or integration test.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ split `cargo.rs`, `compare.rs`, and `tests/integration/run.rs` into cohesive submodules to cut agent context overhead and merge conflicts across upcoming `compare` and `sim` quests (rejected: leaving 2k–6.4k-line monoliths intact).

1. **Split `crates/cargo-swole/src/cargo.rs` into `crates/cargo-swole/src/cargo/` submodules:**
   - `cargo/mod.rs`: build orchestration, `capture`, `discover`, `Discovered`, `Launch`, `Scratch`, and public/crate re-exports (`prune`, `test_targets` already live under `cargo/`).
   - `cargo/config.rs`: Cargo config/runner lookup, `rustc_cfg` / `cfg_matches`, and rustflags/target-feature probing (`probe_with_env`, `without_workspace_remaps`, `resolved`).
   - `cargo/metadata.rs`: `workspace_root`, `members`, `dependencies`, `enabled`, `crates`, and Cargo tree parsing.
   - Move unit tests beside the submodules they exercise (keeping `manifest_test.rs`, `prune/test.rs`, and all existing assertions intact).
2. **Split `crates/cargo-swole/src/compare.rs` into `crates/cargo-swole/src/compare/` submodules:**
   - `compare/mod.rs`: `compare`, `bench`, `inspect` entrypoints and side-by-side coordination.
   - `compare/worktree.rs`: `Repo`, locking (`still_named`), `snapshot`, cached worktree creation, and `sweep_worktrees`.
   - `compare/select.rs`: per-side selector filtering (`-p`, `--bench`, `--features`, `required-features`, `activated`).
   - Move inline unit tests into `compare/test.rs` (keeping `manifest_test.rs` intact).
3. **Split `crates/cargo-swole/tests/integration/run.rs` into focused topic modules under `tests/integration/run/`:**
   - Alongside existing `memory.rs`, `reactor.rs`, `runtime.rs`, `throughput.rs`, and `uring.rs`, group the 6,403-line `run.rs` by domain (e.g., `sim.rs`, `compare.rs`, `inputs.rs`, `allocs.rs`, `features.rs`, `protocol.rs`, `errors.rs`), keeping every test function name and assertion preserved.
4. **Preserve exact behavior and verify:**
   - Keep all `pub` / `pub(crate)` signatures and re-exports identical so callers outside `cargo/` and `compare/` need minimal or zero churn.
   - Run `just ci` in `nix develop` (including Linux tests, doc tests, and Windows cross-clippy).

## Related

- [Eliminate warm preload lock contention, fix Windows sweep race, and wire new fixture tests](/quest/m2/cache-lock-and-fixture-hygiene.md) - touches `compare.rs` `sweep_worktrees` and `tests/integration/run.rs`
- [Keep sim comparison bases warm with canonical-path mount namespaces](/quest/m2/sim-canonical-mount-warm-base.md) - builds on the cleaner `compare/` boundary
- [Prune legacy shims, Valgrind module names, and inline harness tests](/quest/m2/prune-legacy-shims-and-valgrind-names.md) - also touches `cargo.rs`
