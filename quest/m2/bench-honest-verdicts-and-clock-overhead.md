# [S] Make bench verdicts honest and guard per-call clock overhead

## Goal

Eliminate four ways `swole bench` currently misreports or hides uncertainty in its JSON/report verdicts and per-call timing checks:

1. Distinguish `"inconclusive"` from `"unchanged"` in `Verdict` and `--report`/`--json` so an interval crossing `±2%` is never serialized as `"verdict": "unchanged"`.
2. Emit an explicit `"change": { "verdict": "unresolved", "reason": "timer_changed" }` on `Times::Unlike` (wall-clock vs `self_timed`) instead of omitting `"change"` like an added/removed row.
3. Withhold directional verdicts as `"verdict": "unresolved", "reason": "throughput_changed"` when both sides declare throughput and `base_throughput != head_throughput` (while keeping diagnostic ratio/bounds and normalized throughput details).
4. Probe the host's empty `Instant::now()` clock-bracket latency (`clock_overhead_ns`) at `bench` startup, record it in the `bench` report, and withhold per-call directional verdicts (`short_per_call_window`) whenever either one clock tick ≥ 2% OR clock-read overhead ≥ 10% of either side's per-call median (and apply the same threshold to standalone `short_per_call_note`).

Non-goals: adding wall-clock linear-scaling or `returned > wall` heuristics on `#[bench(self_timed)]` (multi-threaded and simulated-time `self_timed` benchmarks in `moq` legitimately return durations that do not scale linearly with wall time), changing `bench` confidence level (`ALPHA`) or the `2%` practical cutoff (`PRACTICAL`), or changing `bench`'s fresh-process launch architecture (covered by [spike-bench-launch-and-counter-pass](/quest/m2/spike-bench-launch-and-counter-pass.md)).

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ Add `Verdict::Inconclusive` (`"inconclusive"`) and reserve `"unchanged"` strictly for intervals wholly inside `±2%` (`ratio.within_practical()`), removing the prose warning in `skills/swole/SKILL.md:199` that tells agents not to trust `"unchanged"` (rejected: keeping `"unchanged"` for noisy intervals crossing `±2%`).
- ✅ Add `UnresolvedReason::TimerChanged` (`"timer_changed"`, emitted on `Times::Unlike` without `value`/`lower`/`upper`/`unit`) and `UnresolvedReason::ThroughputChanged` (`"throughput_changed"`, emitted when both sides declare throughput and `base != head`, keeping diagnostic `value`/`lower`/`upper` and normalized throughput rows while stopping at the first checkpoint after `FLOOR`) (rejected: leaving `Times::Unlike` without `"change"`; flagging `None <-> Some` throughput additions as `throughput_changed`, which would spuriously suppress verdicts when a PR merely adds `bytes = ...` to an unchanged benchmark).
- ✅ Measure host median empty clock-bracket latency `clock_overhead_ns` at `bench` startup and set the per-call unresolved threshold to `(clock_resolution_ns / PRACTICAL).max(clock_overhead_ns / 0.10)` (10% overhead ceiling), reporting `clock_overhead_ns` at top level of `bench` v6 JSON (rejected: checking only `clock_resolution_ns / 0.02`, which is 50 ns on Linux even when `Instant::now().elapsed()` costs 20–500 ns on VMs; subtracting clock overhead from measurements, which introduces bias when overhead varies).
- ✅ Bump `BENCH_SCHEMA_VERSION` from `5` to `6` (`crates/cargo-swole/src/metrics.rs:31`) and use a breaking conventional PR title (`feat(bench)!: ...`), since `"unchanged"` narrows in meaning and `Times::Unlike` gains `"change"` (rejected: keeping `schema_version: 5`).

Why this matters:

- In `crates/cargo-swole/src/bench.rs:1771-1834` and `bench.rs:2010-2016`, Markdown prints `(unchanged)` vs `(inconclusive)`, yet `Verdict` collapses both to `Verdict::Unchanged` and `--report`/`--json` emits `"verdict": "unchanged"` for wide, noisy intervals crossing `±2%`. Agents reading JSON treat inconclusive noise as proof of no regression unless they remember a prose caveat in `skills/swole/SKILL.md:199`.
- In `crates/cargo-swole/src/bench.rs:2208-2220`, `Times::Unlike` omits `"change"` completely in JSON, making a timer-mode switch indistinguishable from an added or removed benchmark unless consumers inspect `base`/`head`/`windows`.
- In `crates/cargo-swole/src/bench.rs:315-359` and `bench.rs:1792-1812`, `declared = [base_throughput, head_throughput]` is never checked by `Verdict::judge` or `paired_settled`, so changing `bytes = 1024` to `bytes = 4096` emits `"verdict": "slower"` on raw per-call time.
- In `crates/cargo-swole/src/bench.rs:1802-1806` and `bench.rs:2100-2114`, `short_per_call_window` checks only `clock_resolution_ns / 0.02` (`50 ns` on Linux where `clock_getres` reports `1 ns`), ignoring real `Instant::now().elapsed()` latency—so even `crates/cargo-swole/tests/integration/bench.rs:1247-1255` had to gate its `short_call` assertion because a Linux host's clock-read latency alone pushed `spin(5)` over 50 ns.

Implementation steps:

1. **Add `Verdict::Inconclusive` and new `UnresolvedReason` variants (`crates/cargo-swole/src/bench.rs`):**
   - Add `Verdict::Inconclusive` (serialized as `"inconclusive"`). Update `Verdict::of(ratio)` (`bench.rs:1780-1788`):
     - `ratio.lower > 1.0 + PRACTICAL` → `Verdict::Slower`
     - `ratio.upper < 1.0 - PRACTICAL` → `Verdict::Faster`
     - `ratio.within_practical()` → `Verdict::Unchanged`
     - otherwise → `Verdict::Inconclusive`
   - Simplify Markdown rendering (`bench.rs:2010-2016`) to match directly on `Verdict::Unchanged` (`" (unchanged)"`) vs `Verdict::Inconclusive` (`" (inconclusive)"`).
   - Update `settled` (`bench.rs:1177`) from `Verdict::of(ratio) != Verdict::Unchanged || ratio.within_practical()` to `Verdict::of(ratio) != Verdict::Inconclusive` (so intervals straddling `±2%` continue sampling instead of stopping early as decided), update the A/A false-positive counter at `bench.rs:3189` to `matches!(Verdict::of(interval), Verdict::Faster | Verdict::Slower)`, and update the straddling-interval assertions at `bench.rs:3220-3224` to `Verdict::Inconclusive`.
   - Add `UnresolvedReason::TimerChanged` (`"timer_changed"`) and `UnresolvedReason::ThroughputChanged` (`"throughput_changed"`).
   - Update `Verdict::unresolved_reason` and `Verdict::judge` to take `declared: [Option<metrics::Throughput>; 2]` and `clock_overhead_ns: f64`, with strict precedence:
     1. `MixedWindow` (incomparable timing windows)
     2. `ShortPerCallWindow` (per-call clock noise corrupts `ratio.value`)
     3. `ThroughputChanged` when `matches!(declared, [Some(b), Some(h)] if b != h)` (valid timing windows, workload size/unit changed)
   - Update `paired_settled` (`bench.rs:1185-1208`) to also return `true` at the first checkpoint after `FLOOR` when `ThroughputChanged` applies (so it does not spend the full `CAP` chasing a directional verdict it will withhold).
   - Update the paired throughput change calculation (`bench.rs:502-523`): keep `metrics::Paired::rate(scale / ratio.value - 1.0)` when `verdict` is `Verdict::Unresolved(UnresolvedReason::ThroughputChanged)` (since `MixedWindow` and `ShortPerCallWindow` take precedence above, `ratio.value` is trustworthy whenever the reason is `ThroughputChanged` and `head.scale(base)` is `Some(scale)`), while `MixedWindow` and `ShortPerCallWindow` continue to emit `"unresolved"`. When throughput units differ (`bytes` vs `items`), `head.scale(base)` returns `None` and `metrics::details` already renders `bytes/s` and `items/s` on separate `added`/`removed` rows.
   - Update `Times::summary` (`bench.rs:1901-1913`) to exhaustively match `UnresolvedReason` (removing the silent `Both` catch-all) so stderr progress logs print `"{} (unresolved: throughput changed)"` for `ThroughputChanged` and note clock resolution/overhead for `ShortPerCallWindow`.
   - Update `report()` (`bench.rs:2208-2220`) to emit `"change": { "verdict": "unresolved", "reason": "timer_changed" }` for `Times::Unlike`, and update `unresolved_note` (`bench.rs:2051-2097`) and `table()` (`bench.rs:2006-2040`) to explain `throughput_changed` (noting base vs head throughput, pointing to the normalized `throughput` row when both sides share a unit, and noting separate unit rows when units differ).
2. **Probe `clock_overhead_ns` and enforce the combined per-call threshold (`crates/cargo-swole/src/bench.rs`, `crates/cargo-swole/src/metrics.rs`):**
   - Add a deterministic, lightweight startup probe `clock_overhead_ns() -> f64` (e.g., 1,000 back-to-back `let s = Instant::now(); std::hint::black_box(()); s.elapsed().as_nanos() as f64`, taking the median, skipping the first few warmup reads so vDSO/clock pages are hot).
   - Define `per_call_threshold_ns(clock_resolution_ns: f64, clock_overhead_ns: f64) -> f64` as `(clock_resolution_ns / PRACTICAL).max(clock_overhead_ns / 0.10)`.
   - Use `per_call_threshold_ns` in both `Verdict::unresolved_reason` (`ShortPerCallWindow`), `unresolved_note`, and standalone `short_per_call_note` (`bench.rs:2100`), explaining both the clock tick and measured clock-read overhead in the note when triggered.
   - Add `Report::clock_overhead_ns(f64)` in `crates/cargo-swole/src/metrics.rs` and record `"clock_overhead_ns"` alongside `"clock_resolution_ns"` in `bench` reports.
   - Bump `BENCH_SCHEMA_VERSION` from `5` to `6` in `crates/cargo-swole/src/metrics.rs:31`.
3. **Update docs, skill, and tests:**
   - Update `docs/reference.md`, `skills/swole/SKILL.md:199`, and `docs/agent-workflow.md` to document `schema_version: 6`, `"verdict": "inconclusive"`, `"reason": "timer_changed"`, `"reason": "throughput_changed"`, `"clock_overhead_ns"`, and the updated `short_per_call_window` rule.
   - Unit tests in `crates/cargo-swole/src/bench.rs` and `crates/cargo-swole/src/bench/test.rs` covering: `Verdict::Inconclusive` vs `Verdict::Unchanged` (including `settled` continuing on straddling intervals), `Times::Unlike` JSON `"change"` payload, `Times::summary` labeling `ThroughputChanged`, `ThroughputChanged` keeping `Paired::rate(scale / ratio - 1)` when units match while separating rows when units differ (and ensuring `None <-> Some` does NOT trigger it and `ShortPerCallWindow` takes precedence over `ThroughputChanged`), `paired_settled` early stop on `ThroughputChanged`, and `per_call_threshold_ns` triggering from `clock_overhead_ns` even when `clock_resolution_ns == 1.0`.
   - Integration tests in `crates/cargo-swole/tests/integration/bench.rs` triggering `"verdict": "inconclusive"`, `"reason": "timer_changed"`, `"reason": "throughput_changed"` (verifying the paired throughput detail row shows the rate change rather than `unresolved` when units match), and tightening the `short_call` assertion at `tests/integration/bench.rs:1247-1255` so `short_per_call_window` is proven unconditionally on Linux as well as macOS.
   - Run `just ci` in `nix develop` and check downstream consumers (`moq`, `rind`, `kodecs`, `moq.pro`) for any scripts parsing `bench` `--report` JSON `schema_version` or `"verdict": "unchanged"`.

## Related

- [Make sim comparison verdicts honest on one-sided spreads, scope changes, and throughput changes](/quest/m2/sim-honest-comparison-verdicts.md) - parallel `sim` comparison verdict cleanup
- [Spike bench launch-copy elimination and merged counter pass](/quest/m2/spike-bench-launch-and-counter-pass.md) - independent `bench.rs` execution spike
- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-announcement breaking change
