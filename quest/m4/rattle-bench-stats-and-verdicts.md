# [S] Rewrite paired bench statistics, stopping rules, and verdicts in Rattle

## Goal

Move all pure statistical calibration, sequential stopping, binomial order-statistic confidence intervals, verdict classification, and deterministic PRNG logic from `crates/cargo-swole/src/bench/stats.rs` into a proven native Rattle crate `rattle/swole_stats`, materialized into `cargo-swole` via `snek rs materialize` and verified against the full Monte Carlo verdict test suite, deleting the superseded Rust implementation.

Non-goals: porting OS clock resolution probes (`clock_getres`, `cntfrq_el0`, `mach_timebase_info`, `QueryPerformanceFrequency` in `bench/stats.rs:367-478`, which stay thin host probes passing exact `f64` resolution values—preserving fractional nanosecond resolutions such as `41.667 ns` on Apple Silicon and `~279.37 ns` on `acpi_pm`—until Wave 3); changing any statistical threshold (`ALPHA = 0.05/9`, `MIN_SAMPLES = 10`, `SLICE = 1ms`, `CAP = 3s`, `SETUP_CAP = 15s`), verdict boundary, or JSON schema field.

## Plan

1. **Create `rattle/swole_stats` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `calibrate`, sequential Bonferroni stopping `until` (8 checkpoints), `Estimate::median` and `rank` (exact binomial order-statistic bounds), `per_call_threshold_ns` (preserving exact `f64` `clock_resolution_ns` with zero integer truncation), `Verdict` (`Unchanged`, `Inconclusive`, `Faster`, `Slower`, `Unresolved`), `UnresolvedReason`, `TimingWindow`, `CallReasons`, `Times`, and `Coin` (xorshift64*).
   - Prove bounds safety on all order-statistic index calculations, overflow-free `u64`/`u128` nanosecond and iteration-count arithmetic, and termination of calibration and checkpoint loops (noting IEEE float ops follow Rattle/snek's float verification boundary).
2. **Materialize & cut over:**
   - Emit via `mir2rs`, replace the pure logic in `crates/cargo-swole/src/bench/stats.rs` with calls to `swole_stats`, and delete the Rust duplicate.
3. **Verify:**
   - Confirm every Monte Carlo verdict test (covering false-positive rate, power, heavy-tailed/bimodal distributions, fractional clock-floor clamping on Apple Silicon / `acpi_pm`, and unresolved/inconclusive transitions) produces identical verdicts and CI bounds; pass `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci`.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
