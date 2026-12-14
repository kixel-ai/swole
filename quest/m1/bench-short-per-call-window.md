# [M] Withhold paired bench verdicts for per-call windows near clock resolution

## Goal

`swole bench` detects when a benchmark's per-call timing window (`before`/`after`, by-value `setup`, or `Drop` output) is too short relative to the host timer's tick resolution, retains the measured durations and paired ratio for diagnosis, and withholds a directional `faster`/`slower` verdict—marking it `unresolved` in stdout and in `--report` (`schema_version` 4)—so sub-tick per-call timing (such as Apple Silicon's 41.67 ns Mach tick flipping a 128 B AES-GCM open from +33.5% slower to −5.9% faster when an identical untimed `after` step is added) never reports as a verified change or verified `unchanged`.

Non-goals: adding a new batched independent-inputs harness API to `crates/swole`; changing `swole sim` counts or `bench`'s 2% verdict threshold for sample-windowed benchmarks; or gating `own time` (`Iterations`) benchmarks whose clock bracket is user-controlled.

## Plan

Decided 2026-12-13 (maintainer, `/quest-import` + `/quest-plan`, [#376](https://github.com/kixel-ai/swole/issues/376)):

- ✅ Detect per-call `bench` windows near timer resolution and withhold directional verdicts (marking them `unresolved` in stdout and `--report`) without adding a new harness API (rejected: adding a batched independent-inputs harness API now; closing as a known hardware limit).
- ✅ Keep `change` in `bench --report` with its diagnostic `value`/`lower`/`upper`, add `"verdict": "unresolved"` plus window and clock-resolution details, and bump `bench` `schema_version` from 3 to 4 (rejected: omitting `change` like `timer changed` in [#134](https://github.com/kixel-ai/swole/pull/134) on `schema_version` 3).
- ✅ Emit the timing window (`sample`/`call`/`own`) on every timed run (`SWOLE_TIME=1`) and bump the harness wire `PROTOCOL` from 1 to 2 so an older harness fails loudly instead of silently skipping the guard (rejected: keeping `PROTOCOL` at 1 and skipping the guard when an older harness omits the window).

Implementation guidance:

- **Harness wire protocol (breaking; mark commit/PR title with `!`)**:
  - In `crates/swole/src/lib.rs`, emit the sampler's timing window (`sample`, `call`, or `own`) unconditionally under `SWOLE_TIME=1` (today `PROFILES` is emitted only when `SWOLE_PROFILE=1`), and bump `PROTOCOL` from `1` to `2` in both `crates/swole/src/lib.rs` and `crates/cargo-swole/src/cargo.rs` (update protocol unit tests and `docs/reference.md`).
  - In `crates/cargo-swole/src/bench.rs`, require every timed process under protocol 2 to declare its window and verify replicas on one side agree on it (alongside `alike`'s timer/throughput check).
- **Clock resolution and threshold**:
  - Probe the host monotonic clock's actual tick resolution in `cargo-swole` without confusing clock-read latency for quantization: use `mach_timebase_info` on macOS (exact `numer/denom` Mach tick, e.g., `125/3` ns on Apple Silicon), `QueryPerformanceFrequency` on Windows, and on Linux combine `clock_getres(CLOCK_MONOTONIC)` with the hardware counter tick where coarse (such as reading `CNTFRQ_EL0` on Linux aarch64, or only treating an observed `Instant::now()` step as a quantized tick when repeated back-to-back reads return identical timestamps rather than measuring TSC/vDSO read latency of ~15–30 ns on x86_64).
  - Apply the guard whenever **either** side of a paired comparison uses `window == "call"` (including mixed `sample` vs `call` pairs, such as when head adds an `after` step to a benchmark that previously timed per-sample) and that side's per-call duration is under `tick_ns / PRACTICAL` (one clock tick exceeds the 2% verdict threshold, ~2.08 µs on Apple Silicon's 41.67 ns tick), because summing `iterations` independent per-call brackets keeps phase-locked or out-of-order bias at `O(tick_ns / call_ns)`. Leave `window == "sample"` unaffected because its single bracket targets `SLICE` (1 ms) during calibration; a mixed `sample`/`call` pair whose `call` side is comfortably above `tick_ns / PRACTICAL` still compares normally.
- **Verdict, stdout, and `--report` (`schema_version` 4)**:
  - Add `Verdict::Unresolved` in `crates/cargo-swole/src/bench.rs`, bump `BENCH_SCHEMA_VERSION` from `3` to `4` in `crates/cargo-swole/src/metrics.rs`, and document the change in `docs/reference.md`.
  - In `--report`, keep `change`'s diagnostic `value`, `lower`, `upper`, and `unit`, set `"verdict": "unresolved"`, and record the timing window and clock resolution (`window`, `clock_resolution_ns`, or a structured reason) so consumers cannot treat it as `unchanged` or directional.
  - In stdout tables and progress summaries, clearly label unresolved rows (never `(unchanged)`, `faster`, or `slower`, and never ranked as `Moved`) and explain why in a note below the table.
  - Ensure `Times::flagged()` returns `false` for `Unresolved` and `until()`/`settled()` does not spend the full 3 s `CAP` chasing a verdict already known to be unresolved once calibrated.
- **Verification**:
  - Add unit and integration tests covering protocol 2 window reporting, unresolved verdict emission in stdout and `--report` v4 (using a controllable/coarse clock resolution in tests so the guard is exercised on Linux CI too, including both `call`/`call` and mixed `sample`/`call` pairs), and non-triggering `sample`-windowed and comfortably long per-call controls.
  - Validate on macOS Apple Silicon (e.g., `mini`) against the pinned [kixel-ai/rind#1971](https://github.com/kixel-ai/rind/pull/1971) M5 witness (with/without redundant `after = restore_dit`, an identical-binary control, and a comfortably long per-call control) and against a finer-timer Linux host.
- **Downstream follow-ups (breaking `schema_version` 4 and `PROTOCOL` 2)**:
  - File follow-up issues (or update per `AGENTS.md`) for affected consumers once this lands: `moq-dev/moq` (`bench/kuic.py` and `bench/kuic.test.py`, which assume `verdict` is `unchanged`/`slower`/`faster`), `moq-dev/kodecs` (`.github/workflows/nightly.yml` and [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), which pin `schema_version` and inspect `change.verdict`), `kixel-ai/rind`, `moq-dev/moq.pro`, and `kixel-ai/rust2`. Note in each downstream upgrade follow-up that raising `PROTOCOL` to 2 causes a PR bumping both runner and harness to fail its `swole sim main` comparison against a protocol-1 base, requiring a bypass or two-step rollout.

## Closes

- [#376](https://github.com/kixel-ai/swole/issues/376)
