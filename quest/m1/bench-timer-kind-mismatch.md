# [S] Fix OWN_TIMER emission and suppress paired bench timing verdicts on timer-kind change

## Goal

Every self-timed benchmark (`Iterations -> Duration`) emits `OWN_TIMER` regardless of whether it declares throughput (`bytes` or `items`), and paired `swole bench <base>` never produces a timing speedup, slowdown, ratio, `likely cause`, or profiling trigger when base and head use different timer kinds (harness wall clock vs self-timed). Both sides' individual timings remain available, `--report` records each side's timer kind in a benchmark-level `timers` object (outside the measure maps) and omits `"change"` on mismatch, and `--out metrics.json` exports self-timed benchmarks under `own time (<host>)` instead of `time (<host>)` so downstream trackers never compare unlike timers.

Non-goals: changing how `sim` or `quick` count self-timed benchmarks.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#113](https://github.com/kixel-ai/swole/issues/113)):

- ✅ Fix `OWN_TIMER` emission in `crates/swole` and suppress paired `bench` timing verdicts/ratios when base and head timer kinds differ (rejected: leaving wall-clock and self-timed sides comparable).
- ✅ Time each side `alone` on timer-kind mismatch AND export self-timed benchmarks under a distinct `own time (<host>)` series in `--out metrics.json` (rejected: keeping `time (<host>)` in `metrics.json`, which would still mix wall-clock and self-timed points in Kixel Quest series; still running `paired` on mismatch).

Culprit: [kixel-ai/swole#16](https://github.com/kixel-ai/swole/pull/16) (`crates/swole/src/lib.rs:252-261` only emitted `OWN_TIMER` inside `case.throughput.as_ref()`, and `crates/cargo-swole/src/bench.rs:332-343` paired and computed a ratio whenever both sides existed regardless of `own[0] != own[1]`).

- Harness (`crates/swole/src/lib.rs:252-261`): emit `OWN_TIMER` (`swole timer own <name>`) unconditionally whenever `sampler.self_timed()` is true, even without `bytes` or `items` (this also fixes `scaling::table` and `bench` throughput suppression for self-timed benches without throughput).
- Runner (`crates/cargo-swole/src/bench.rs`):
  - `Process::spawn` (`bench.rs:1720`) runs `sample(1)` before pairing, so `base.own_timer != head.own_timer` is already known at `bench.rs:317`. When they differ, time each side `alone` instead of `paired` (avoiding cross-distorting calibration and `apart` early-stopping between wall clock and a custom timer).
  - Represent mismatched sides explicitly in `Times` (e.g. `Times::Unlike { base, head }` or `ratio: Option<Estimate>`): print both individual timings with `timer changed` in `table()` (no `%` change, no 95% CI, no `Rank::Moved`, no `diagnose::cause`, no `timed.changed()` profiling trigger).
  - In `report()` (`bench.rs:1623-1633`), omit `"change"` on mismatch and record timer kinds in a benchmark-level `"timers"` object using the exact same side keys as the emitted measure maps (e.g. `"timers": { "base": "wall", "head": "own" }` for a paired case, `{ "head": "own" }` for a single-run or added case, and `{ "base": "own" }` for a removed case), never inside the `base`/`head` measure maps where a user `swole::Counter::new("timer")` can live and schema-v1 readers expect every entry to be a measure object (keeps `SCHEMA_VERSION = 1`).
  - In `file()` (`bench.rs:1536-1582`), export self-timed sides under `own time (<host>)` (and list its unit in `units`) while wall-clock sides stay under `time (<host>)`. Update `README.md` / `crates/swole/README.md` to document `own time (<host>)`, and update shared `bench --out` test helpers so they allow multiple timing keys (`time (...)` and `own time (...)`) and select the expected key per side and timer kind.
- Add integration tests covering both directions (`wall -> own` and `own -> wall`), verifying `table`, `--report` (both individual timings present, `"change"` absent, benchmark-level `"timers"` set, and a counter named `"timer"` preserved without collision), and `--out metrics.json` (distinct `time` vs `own time` series), plus a same-timer control (`wall -> wall` and `own -> own`) and a self-timed bench without `bytes`/`items`.

## Closes

- [#113](https://github.com/kixel-ai/swole/issues/113)
