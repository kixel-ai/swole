# [S] Fix bench clock-overhead probe and verdict edge cases

## Goal

`swole bench` measures per-call clock overhead accurately even on coarse host clocks (such as macOS and Windows, never quantizing to `0 ns`), settles and reports same-unit `throughput_changed` paired rate comparisons with their 95% confidence interval instead of stopping early at 10 pairs, and explains `timer_changed` comparisons below the headline table alongside the other `unresolved` reasons—without changing `bench` report `schema_version` 6.

Non-goals: bumping `BENCH_SCHEMA_VERSION` past 6, subtracting clock overhead from measured times, changing the ±2% practical threshold or 10% clock-overhead cutoff, or pursuing the folded counter pass from [bench-execution-spike.md](/docs/bench-execution-spike.md).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` after 24h PR audit): ✅ plan this pre-`v0.5.0` `[S]` cleanup quest gating [announce-swole](/quest/m2/announce-swole.md) and [publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md) so the [#535](https://github.com/kixel-ai/swole/pull/535) verdict/clock bugs are fixed before `v0.5.0` ships (rejected: shipping `v0.5.0` unblocked; dropping).

1. **Measure `clock_overhead_ns()` by averaging batched empty brackets (`crates/cargo-swole/src/bench.rs`):**
   - Replace the single-bracket median in `clock_overhead_ns()` (`bench.rs:1416-1423`)—which quantizes to `0.0` (or flips discontinuously between `0` and 1 tick) whenever `clock_resolution_ns > clock_overhead_ns` on macOS (41.67 ns tick), Windows (100 ns QPC tick), or coarse VMs—with a batched mean-per-bracket measurement: warm up first, then across 50 batches sum 128 individual empty brackets' own `start.elapsed()` durations (`let start = Instant::now(); std::hint::black_box(()); start.elapsed()`), divide each batch's sum by 128, and take the median across those 50 batch means. Summing the inner `elapsed()` values (rather than wrapping the loop in an outer timer, which would charge both clock reads per bracket and roughly double the estimate on Linux) preserves the exact single-bracket quantity that `timed_call` incurs while averaging out coarse clock ticks.
   - Keep the guard-only contract (`per_call_threshold_ns` remains `(resolution_ns / PRACTICAL).max(overhead_ns / 0.10)` and never subtracts overhead from benchmark timings).
   - Update `docs/reference.md` where it describes the startup `clock_overhead_ns` probe as 1,000 individual brackets.
2. **Settle and report same-unit `throughput_changed` rates honestly (`crates/cargo-swole/src/bench.rs`, `crates/cargo-swole/src/metrics.rs`):**
   - In `paired_settled` (`bench.rs:1170-1186`), stop early on `MixedWindow`, `ShortPerCallWindow`, `TimerChanged`, and `ThroughputChanged` when units differ (`head.scale(base).is_none()`) or either side is `self_timed` (`window.is_own()`).
   - When `ThroughputChanged` shares a throughput unit on a wall-clock comparison (`head.scale(base) == Some(scale)` and `!base_window.is_own()`), keep sampling until the scaled rate ratio (`scale / ratio`, i.e., `logs` shifted by `-scale.ln()`) settles under `settled(..., true)` (or hits the normal cap).
   - In `Times::paired_rate` (`bench.rs:1905-1931`) and `metrics::Paired::rate`, display the 95% confidence interval and verdict note (`(unchanged)` / `(inconclusive)` when not beyond ±2%) on the normalized `throughput` detail row for `ThroughputChanged` instead of an un-intervaled bare point percentage. Keep `report` JSON `change` at `schema_version: 6` (`{"verdict": "unresolved", "reason": "throughput_changed", ...}`).
3. **Align `Times::Unlike` (`timer_changed`) guidance below the table (`crates/cargo-swole/src/bench.rs`):**
   - Handle `Times::Unlike { base, head }` in `unresolved_note` (`bench.rs:2112-2177`) so `timer_changed` prints an explicit remediation line below the headline table (naming base vs head windows and telling callers to match `self_timed` on both sides), consistent with `mixed_window`, `short_per_call_window`, and `throughput_changed`, while keeping the table cell (`timer changed`) and JSON (`{"verdict": "unresolved", "reason": "timer_changed"}`) intact.
4. **Fold the two tiny `#531`/`#532` nits and add tests:**
   - Remove the orphaned `"  Add only inside the measured call."` line (or fold `"Update only inside the measured call."` into the `Counter`/`Peak` bullet) in both `skills/swole/SKILL.md` and `crates/cargo-swole/SKILL.md`.
   - In `crates/swole-macros/src/lib.rs:70`, replace `n.base10_digits() == "0"` with `n.base10_parse::<u128>().is_ok_and(|value| value == 0)` so zero spellings like `bytes = 00` fail at compile time alongside `bytes = 0`.
   - Add unit tests in `crates/cargo-swole/src/bench/test.rs` and `crates/cargo-swole/src/bench.rs` covering: batched `clock_overhead_ns()` returning a positive finite estimate; `paired_settled` continuing past 10 pairs for same-unit `ThroughputChanged` when the scaled rate interval straddles ±2% while still stopping early on unit-changed or `self_timed` `ThroughputChanged`; `paired_rate` formatting the interval/verdict; `unresolved_note` emitting guidance for `Times::Unlike`; and a `swole-macros` unit test for `bytes = 00`.
   - Run `just ci` in `nix develop`.

## Related

- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-`v0.5.0` fix
- [Publish swolesim's initial crates.io release](/quest/m2/publish-swolesim-initial.md) - waits for pre-`v0.5.0` fixes before releasing `v0.5.0`
- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - parallel pre-`v0.5.0` cleanup
