# [S] Fix bench perf-sampling throttle failures and pairing spin flake

## Goal

`swole bench` retries perf sampling at coarser periods when the kernel throttles interrupts (still failing closed if throttling persists, never reporting truncated profiles), and `tests/bench.rs::pairs_a_base_commit_with_the_working_tree` uses an 8x spin ratio so both `swole bench` and `just ci` survive loaded hosts without flaking. Non-goal: accepting throttled/incomplete profiles or removing pairing assertions.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`):

- ✅ Retry profiling at coarser periods (e.g. 2x / 4x `PERIOD`, bounded by `/proc/sys/kernel/perf_event_max_sample_rate`) when `samples.throttled > 0`, failing closed if throttling persists (rejected: keeping hard fail on first throttle and only isolating the test; lowering default `PERIOD` globally to 4-5 kHz, which reduces 250 ms sample counts on quiet hosts).
- ✅ Bundle the loaded-host spin-ratio flake in the same test ([kixel-ai/swole#175](https://github.com/kixel-ai/swole/issues/175)) here and raise head's spin count from `2000` to `8000` to match `tests/bench.rs:155` (rejected: closing as unsupported load 30-40).

Culprits:

- `crates/cargo-swole/src/perf.rs:194` hardcodes `PERIOD = 250_007` (~20 kHz at 5 GHz, 5x Linux `perf`'s 4 kHz default) and `crates/cargo-swole/src/bench.rs:1266-1272` hard-fails on any `PERF_RECORD_THROTTLE` without backoff (surfaced after [kixel-ai/swole#188](https://github.com/kixel-ai/swole/pull/188) turned standalone profiling on by default and [kixel-ai/swole#159](https://github.com/kixel-ai/swole/pull/159) profiled flagged paired changes).
- `crates/cargo-swole/tests/bench.rs:439,508,610` used only a 2x spin ratio (`1000` vs `2000`) while asserting `> 1.5x` wall ratio.

Implementation guidance:

- In `crates/cargo-swole/src/bench.rs` (`profile()`), when `samples.throttled > 0` (and `samples.lost == 0`, or when resampling after throttle), retry a bounded number of times at progressively coarser periods (e.g. `2 * period`, `4 * period`, respecting `kernel.perf_event_max_sample_rate` if readable). Keep the hard fail-closed error when retries still throttle or lose samples, and in paired runs ensure both sides of the pair use the same final (coarsest) period so paired hot-function shares compare equal resolution.
- Add unit/integration test coverage for throttle backoff and for still failing closed when throttling persists (using a test seam or short period, never loading host CPU).
- In `crates/cargo-swole/tests/bench.rs:439,508,610-614,633,648`, bump head's `spins(2000, "new")` to `spins(8000, "new")`, update the stale `"Twice the spins"` comment and `> 1.5 *` threshold at lines `610-614` (e.g. to `> 2.0 *`, matching `tests/bench.rs:155`), and update the exact `spins` counter assertions at `633` and `648` (`calibrate()` still targets `SLICE = 1ms`, so runtime is unchanged).

## Hosts

- linux - perf sampling throttling is Linux `perf_event_open`

## Closes

- [#205](https://github.com/kixel-ai/swole/issues/205)
- [#175](https://github.com/kixel-ai/swole/issues/175)
