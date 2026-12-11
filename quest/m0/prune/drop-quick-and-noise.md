# [M] Delete swole quick mode and learned noise floors

## Goal

Remove `swole quick` (`Mode::Quick`) and its learned noise-floor cache (`crates/cargo-swole/src/noise.rs`) from the CLI, runner, comparison path, `fingerprint`, `doctor`, tests, and documentation, leaving `sim` and `bench` as the two benchmark modes.

Non-goals: removing `swole bench`'s hardware counter support (simplified separately in [simplify-perf-counters](/quest/m0/prune/simplify-perf-counters.md)) or removing `swole sim`.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Delete `swole quick` and `noise.rs` (~1.5k+ LOC), leaving two clear modes (`sim` and `bench`) and unlocking removal of user-space `rdpmc` from `crates/swole` (rejected: keeping `swole quick` as a separate native single-shot edit loop). Keeping [SwoleSim](/quest/m1/swole-sim/README.md) (5-29x faster than Valgrind) removes the motivation for a separate native single-shot instruction-counting mode.

Implementation guidance:

- Delete `crates/cargo-swole/src/noise.rs` and remove `Mode::Quick` and all `quick` branches across `lib.rs`, `compare.rs`, `perf.rs`, `fingerprint.rs`, `metrics.rs`, `doctor.rs` (`quick_counters`), `reuse.rs`, `diagnose.rs`, and `preload.rs` (dropping `quick`-only preload assumptions while keeping what `sim` and `bench` still need).
- Remove `quick`-specific tests from `crates/cargo-swole/tests/` and update `README.md`, `AGENTS.md`, `docs/reference.md`, `docs/agent-workflow.md`, and `crates/swole/README.md` to document the two-mode (`sim` and `bench`) workflow.
- Verify `just ci` passes with zero `quick` references remaining in active code and docs.

## Required

- [Replace core leasing with simple flock + pin and replace A/A timing floors with 95% CI + 2% threshold](/quest/m0/prune/simplify-cores-and-timing.md) - removes `timing.rs`, which imports `crate::noise::{store, lock, save}`
- [Delete scaling curve fitting, swole bisect, and alloc_profile histograms](/quest/m0/prune/drop-scaling-bisect-alloc-profile.md) - removes `bisect.rs`, which selects `Mode::Quick`
