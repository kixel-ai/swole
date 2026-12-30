# [S] Split crates/cargo-swole/src/bench.rs into focused submodules

## Goal

`crates/cargo-swole/src/bench.rs` (4,073 lines) is decomposed into small, cohesive submodules—orchestration, statistics/verdicts/clock probes, reporting/tables, and timed-process protocol—reducing agent context overhead and merge conflicts across upcoming `bench` work with zero behavior, CLI, or report schema changes.

Non-goals: changing any timing algorithm, verdict rule, clock probe, or report schema (owned by [bench-verdict-and-clock-probe-fixes](/quest/m2/bench-verdict-and-clock-probe-fixes.md)).

## Plan

Decided 2026-12-29 (agent, under the maintainer's post-[#549](https://github.com/kixel-ai/swole/pull/549) directive to reconsider over-pruned compounding work and decide autonomously): ✅ execute the `bench.rs` structural split that the 2026-12-28 decision deferred until the spike verdicts landed (all three spikes have now merged in `#538`, `#541`, and `#542`), unblocked from [announce-swole](/quest/m2/announce-swole.md) (rejected: leaving the 4,073-line monolith intact ahead of folded counter work).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ defer to `m3` so `bench.rs` is split only after `m2` finishes and when upcoming `bench` work touches it, following the drop of `bench-fold-counter-pass` (rejected: dropping this split; keeping it in `m2`).

1. **Split `crates/cargo-swole/src/bench.rs` into `crates/cargo-swole/src/bench/` submodules:**
   - `bench/mod.rs`: `bench()` entrypoint, `narrow`, `usage`, `measured`, `count`/`counted`/`sample`/`inspect`/`backoff` orchestration, and `by_name`.
   - `bench/stats.rs`: `Sample`, `Estimate`, `rank`, `Coin`, `Clock` (`clock_overhead_ns`, `clock_resolution_ns`, platform tick probes), `CallReason`/`CallReasons`/`TimingWindow`, `Time`, `UnresolvedReason`, `Verdict`, `Times`, and stopping/calibration loops (`calibrate`, `until`, `settled`, `paired_settled`, `alone`, `paired`).
   - `bench/report.rs`: `duration`, `change`, `table`, `unresolved_note`, `short_per_call_note`, `file`, `report`, `BenchProfiles`, `findings`, and `number`.
   - `bench/process.rs`: `Process`, `Single`, `time_one`, `sample_pair`, and `alike`.
   - Move inline unit tests beside the submodules they exercise (keeping `bench/test.rs` intact and ensuring zero tests are dropped or weakened).
2. **Preserve exact behavior and verify:**
   - Keep every current `pub` and `pub(crate)` item of `bench` (including `ALPHA`, `LAUNCH`, `INSPECTED`, `INSPECT_WALL`, `bench`, `Taken`, `inspect`, `Estimate`, `CallReason`, `CallReasons`, `TimingWindow`, `Time`, `UnresolvedReason`, `Verdict`, `Times`, and `table`) re-exported with identical signatures and visibility so callers outside `bench/` need no churn.
   - Run `just ci` in `nix develop` (including Linux tests, doc tests, and Windows cross-clippy).

## Required

- [Fix bench clock-overhead probe and verdict edge cases](/quest/m2/bench-verdict-and-clock-probe-fixes.md) - lands pre-`v0.5.0` behavioral fixes in `bench.rs` before moving code into `bench/` submodules
- [Enable bench heap allocation and thread-detection preloads on aarch64 Linux](/quest/m2/bench-aarch64-linux-preload.md) - edits `bench.rs` preload `cfg!` gates before `bench.rs` moves into submodules
