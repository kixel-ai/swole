# [S] Fix bench calibration spikes, zero-enabled perf reads, and recorded zero-head ratios

## Goal

Fix three verified small-diff measurement bugs in `swole bench` and its harness: confirm `calibrate()` so a single OS preemption spike cannot lock `iterations = 1`, fail loud when a Linux perf counter reads `enabled == 0`, and handle `head[i] == 0.0` cleanly in `recorded::change` without `-inf` log-midpoint distortion.

Non-goals: raising `MIN_SAMPLES` (`10` is intentional per [PR #473](https://github.com/kixel-ai/swole/pull/473) and `docs/reference.md:994-996`); changing paired coin-flip ordering; adding startup clock-overhead probes, HPET parsing, error-widened `Window::Sample` ratio algebra, `< 2,000` `Window::Call` `prctl` caveats, or non-stationarity/throttling verdict suppression.

## Plan

- **Confirm `calibrate()` against single-probe preemption spikes (`crates/cargo-swole/src/bench.rs:1126-1146`):**
  - `calibrate()` currently locks `iterations` the first time any side returns `sample.nanos >= SLICE` or `sample.wall >= WALL`. One 1 ms OS preemption on the `iterations = 1` probe locks `iterations = 1` for every subsequent sample, counter pass, and `inspect --native` profile.
  - When `full` first triggers at `iterations`, take one confirmation pass (or require 2 of 3 probes at that `iterations` to meet `SLICE`/`WALL`) before locking `iterations`; if the first probe was a transient preemption spike, continue doubling.
- **Fail loud on zero-enabled perf counters in the harness (`crates/swole/src/perf.rs:321-338`):**
  - `crates/swole/src/perf.rs:331` (`read()`) checks only `if enabled != running`, unlike `crates/cargo-swole/src/perf.rs:994` (`running == 0 || running != enabled`). If a counter was never enabled (`enabled == 0 && running == 0`), `read()` silently returns `Ok(0)` instead of failing loud per `AGENTS.md`.
  - Fail loud when `enabled == 0 || enabled != running` with a clear error message when `enabled == 0`.
- **Handle `head[i] == 0.0` in `recorded::change` without `-inf` log averaging (`crates/cargo-swole/src/recorded.rs:169-188`):**
  - `change(base, head)` checks only `if base.iter().all(|&b| b > 0.0)` and computes `(h / b).ln()` for each pair. When `head` contains zeros alongside positive values on an even sample count (e.g., half `0.0` and half `10.0` against `base = 10.0`), the median averages `-inf` with `0.0` (`-inf`) and `exp(-inf)` collapses the midpoint to `-100.00%` instead of `-50.00%`.
  - When `base.iter().all(|&b| b > 0.0)` and `head.iter().any(|&h| h == 0.0)`, compute `Estimate::median` directly over linear paired ratios `h / b` (preserving pairing, reporting `-100.00% (-100.00% to -100.00%)` for `4 → 0`, and reporting the exact linear midpoint when an even sample straddles zero and non-zero pairs), while keeping log-ratio midpoints whenever both `base` and `head` are strictly positive.
- **Verification:**
  - Unit tests for: `calibrate()` recovering from a single-probe preemption spike via a mock `Side`, `crates/swole/src/perf.rs::read` failing on `record(0, 0, 0)`, and `recorded::change` covering both all-zero `head` (`4 → 0` giving `-100.00%`) and an even sample straddling `0.0` and positive `head` values (no `-inf` collapse).

## Related

- [https://github.com/kixel-ai/swole/pull/473](https://github.com/kixel-ai/swole/pull/473) - fresh processes per paired timing ratio (merged)
- [bench-zero-alloc-copy-args](/quest/m2/bench-zero-alloc-copy-args.md) - eliminates `Fresh::timed` `Vec<I>` overhead in `Window::Sample`
