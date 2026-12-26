# [S] Label standalone sim columns/estimated cycles and clarify doctor sim_cpu_features

## Goal

Standalone `swole sim` stdout prints a Markdown table with explicit units (`| benchmark | instructions | estimated cycles |`) so `estimated cycles` is always visible (including 11–50 benchmark suites), and `swole doctor` reports `sim_cpu_features` as `available` when only determinism-hidden RNG features (`rdrand`/`rdseed`) are hidden, reserving `unsupported` (`degraded`) for hidden ISA/SIMD features (`avx512*`, `amx*`, `apx`).

Non-goals: changing SwoleSim's guest CPUID policy (`rdrand`/`rdseed` stay hidden in `sim` for determinism); changing `metrics.json` (`--out`) or `sim` compare `--report` schemas beyond the `doctor::SCHEMA_VERSION` bump inside `capabilities`.

## Plan

Decided 2026-12-26 (maintainer, delegated):

- ✅ **Standalone `swole sim` stdout format:** switch `metrics::table` to a Markdown table `| benchmark | instructions | estimated cycles |` (consistent with `swole sim <base>` and `swole bench` tables), keeping `~` and `(least to most)` spread markers on sampled rows and leaving structured script consumption to `--json` / `--report` (rejected: keeping unlabeled `COUNT  NAME` lines; adding a plain text header without `estimated cycles`, which leaves `estimated cycles` hidden on 11–50 benchmark suites even though truncation and hot-functions rank by it).
- ✅ **`swole doctor` `sim_cpu_features` state:** report `State::Available` (noting `rdrand`/`rdseed` are intentionally hidden for determinism) when only determinism-hidden RNG features are hidden, and reserve `State::Unsupported` (and inclusion in `degraded`) for hidden ISA/SIMD features (`avx512*`, `amx*`, `apx`); bump `doctor::SCHEMA_VERSION` from `3` to `4` per `AGENTS.md` because `sim_cpu_features`'s state meaning changes in `doctor --json` and `sim --report`'s `capabilities` (rejected: leaving every modern x86_64 Linux CPU permanently flagged as `degraded` / `"1 of 7 checks not available"`).

Implementation guidance:

- **Standalone `swole sim` Markdown table (`crates/cargo-swole/src/metrics.rs`, `crates/cargo-swole/src/lib.rs`):**
  - Replace the unlabeled `COUNT  NAME` output in `metrics::table` with a Markdown table `| benchmark | instructions | estimated cycles |` (matching the formatting conventions of `swole sim <base>` and `swole bench`), carrying `~` and spread ranges on sampled (`threaded`) rows for both columns.
  - Because `estimated cycles` now appears directly in the headline table, suites of 11–50 benchmarks expose the metric used for ranking truncation (`ranked below these 50 by estimated cycles`) and hot functions without requiring `--all-details`.
  - Update unit tests in `crates/cargo-swole/src/metrics.rs`, integration assertions in `crates/cargo-swole/tests/integration/run.rs`, and `docs/reference.md`.
- **`swole doctor` `sim_cpu_features` classification (`crates/cargo-swole/src/doctor.rs`):**
  - Partition `hidden_cpu_features` into determinism-hidden RNG features (`rdrand`, `rdseed`) vs ISA/SIMD features (`avx512*`, `amx*`, `apx`, or any other hidden feature).
  - In `doctor::hidden`:
    - When no features are hidden, return `State::Available` as today.
    - When only `rdrand`/`rdseed` are hidden, return `State::Available` with detail noting they are intentionally hidden for deterministic simulation (so `degraded` stays empty and healthy modern x86_64 Linux CPUs do not print `"1 of 7 checks not available"`).
    - When any ISA/SIMD feature is hidden, return `State::Unsupported` naming the hidden ISA/SIMD features (and noting `rdrand`/`rdseed` separately or concisely if also hidden).
  - Bump `doctor::SCHEMA_VERSION` from `3` to `4` (`crates/cargo-swole/src/doctor.rs:28`), update `doctor.rs` unit tests, `crates/cargo-swole/tests/integration/run.rs` (`capabilities` assertions), and `docs/reference.md`.

## Related

- [bench-threads-preload-and-window-dx](/quest/m2/bench-threads-preload-and-window-dx.md) - also updates `crates/cargo-swole/src/doctor.rs`
- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - provides structured `--json` output for scripts so stdout tables can optimize for human/agent readability
