# [S] Add Monte Carlo statistical verification for bench verdicts

## Goal

`swole bench`'s sequential-stopping confidence interval, verdict classification (`faster`, `slower`, `unchanged`, `inconclusive`, `unresolved`), and `clock_overhead_ns` / `short_per_call_window` guards are verified by fast seeded Monte Carlo tests in `cargo test`, proving ≤5% A/A false-directional rate across normal, bimodal/preempted, and coarse-tick quantized clocks (41.67 ns macOS, 100 ns Windows) and high A/B power beyond ±2%.

Non-goals: changing the ±2% practical threshold, changing `BENCH_SCHEMA_VERSION`, or running slow wall-clock benchmarks during `cargo test`.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ add seeded Monte Carlo statistical verification for `bench`'s verdict engine so clock quantization and sequential-stopping edge cases (like `#535`'s bugs) are caught mechanically in `just test` rather than by manual spot checks (rejected: keeping only hand-crafted sample arrays in `bench/test.rs`).

1. **Test A/A false-directional rate across synthetic noise regimes (`crates/cargo-swole/src/bench/test.rs`):**
   - Drive `paired(...)` and `Times::pairs(...)` with a fast deterministic PRNG (zero new runtime dependencies) across hundreds of synthetic A/A trials for:
     - low-variance Gaussian noise (0.5% and 2% CV);
     - heavy-tailed / preemption-contaminated timing (5–15% outlier spikes 2×–10× slower);
     - linear host drift across pairs (cancelled by pairing);
     - coarse clock quantization at 1 ns (Linux), 41.67 ns (Apple Silicon mach tick), and 100 ns (Windows QPC), verifying both quantized `clock_overhead_ns` detection and `short_per_call_window` refusal when one tick ≥ 2% or overhead ≥ 10% of the per-call median.
   - Assert that false `faster`/`slower` verdicts stay within the configured family-wise error bound (`<= 0.05` with exact binomial tolerance over the trial count) and never produce `unchanged` when noise leaves the interval straddling ±2%.
2. **Test A/B power, equivalence settling, and edge-case verdicts:**
   - Assert that true ±5% and ±10% shifts settle cleanly to `faster`/`slower` with high power, that true ±0.5% shifts at low noise settle to `unchanged` rather than stalling at max pairs, and that `ThroughputChanged` (same-unit vs unit-changed vs `self_timed`), `MixedWindow`, and `TimerChanged` verdicts hold across randomized sample streams.
3. **Validate:**
   - Keep the full Monte Carlo suite deterministic and under ~1 s in debug builds.
   - Run `just ci` in `nix develop`.

## Required

- [Fix bench clock-overhead probe and verdict edge cases](/quest/m2/bench-verdict-and-clock-probe-fixes.md) - fixes the `#535` coarse-clock `clock_overhead_ns` quantization and same-unit `throughput_changed` settling bugs that this suite asserts

## Related

- [Split crates/cargo-swole/src/bench.rs into focused submodules](/quest/m3/split-bench-module.md) - splits `bench.rs` into `bench/stats.rs`
