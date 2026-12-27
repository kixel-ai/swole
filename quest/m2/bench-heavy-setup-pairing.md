# [S] Audit and tune paired bench budget on heavy-setup benchmarks

## Goal

`swole bench <base>` reliably reaches a directional verdict on heavy-setup benchmarks (for example 50–300 ms setup per process) with a real regression instead of prematurely exhausting the 3 s `CAP` at `MIN_SAMPLES = 10` pairs and returning `(inconclusive)`.

## Plan

Decided 2026-12-27 (maintainer, `/quest-plan`): ✅ keep `cargo.rs` and `compare.rs` heuristics frozen (no new resolver machinery) and audit/tune `bench.rs`'s fresh-process-per-pair budget on heavy-setup benchmarks (rejected: pruning existing `cargo.rs`/`compare.rs` heuristics now; leaving `bench.rs` unexamined).

Background:

- PR `#473` switched paired `bench` (`crates/cargo-swole/src/bench.rs`) to spawn two fresh processes per pair so process-layout luck affects only one ratio, charging the full pair lifetime (process spawn + `setup` + startup call + doubling warmup + measured sample + exit) against `CAP` (`3s`).
- For benchmarks whose `setup` takes 100–250 ms, 10 pairs = 20 fresh setups (2–5 s) plus `sample_pair`'s startup call and doubling warmup (`0..=iterations.ilog2()`, which executes 3 calls per process even when `iterations == 1`), so sampling stops immediately at `MIN_SAMPLES = 10` where the order-statistic 95% interval at `ALPHA = 0.05 / 9` is widest (the extreme order statistics `[1, 8]` of 10).

Investigation and fix:

1. Measure paired `swole bench` behavior on synthetic heavy-setup fixtures (e.g. 50 ms, 150 ms, and 300 ms setup with both 0% change and a real 10% regression) to quantify how often heavy-setup pairs land `(inconclusive)` at `CAP = 3s` and where time is spent (setup vs redundant `iterations == 1` warmup vs process spawn).
2. Fix any wasted per-pair overhead (such as avoiding redundant warmup calls when the startup call already warmed `iterations == 1`, if measurements confirm it preserves A/A parity) and tune the stopping budget cleanly (for example, allowing heavy-setup pairs to reach the second checkpoint when timed work is short, or bounding setup-dominated runs with a documented wall cap) while keeping fresh-process layout randomization and A/A soundness intact.
3. Add a targeted integration test in `crates/cargo-swole/tests/integration/bench.rs` covering a heavy-setup paired comparison, and update `docs/reference.md` if any stopping rule or budget changes.
4. Verify `just ci` passes.
