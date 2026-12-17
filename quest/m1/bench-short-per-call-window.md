# [M] Surface bench timing windows and withhold unreliable per-call or mixed-window verdicts

## Goal

`swole bench` emits each side's timing window (`sample`, `call`, or `own`) and per-call fallback reason on every timed run (`PROTOCOL` 2) and records them on every `bench --report` v4 row (standalone and paired), withholds directional `faster`/`slower` verdicts—marking them `unresolved` in stdout and `--report` (`schema_version` 4)—whenever either side uses a per-call window near the host clock's tick resolution OR the two sides use mixed `sample`/`call` windows, and keeps intentional `Drop` return support without stderr warnings or opt-ins.

Non-goals: adding a new batched independent-inputs harness API to `crates/swole`; warning or requiring explicit opt-in when a benchmark returns a `Drop` value (`needs_drop::<O>()`); changing `swole sim` counts or `bench`'s 2% verdict threshold for matched sample-windowed benchmarks; or gating `own time` (`Iterations`) benchmarks whose clock bracket is user-controlled.

## Plan

Decided 2026-12-13 (maintainer, `/quest-import` + `/quest-plan`, [#376](https://github.com/kixel-ai/swole/issues/376)):

- ✅ Detect per-call `bench` windows near timer resolution and withhold directional verdicts (marking them `unresolved` in stdout and `--report`) without adding a new harness API (rejected: adding a batched independent-inputs harness API now; closing as a known hardware limit).
- ✅ Keep `change` in `bench --report` with its diagnostic `value`/`lower`/`upper`, add `"verdict": "unresolved"` plus window and clock-resolution details, and bump `bench` `schema_version` from 3 to 4 (rejected: omitting `change` like `timer changed` in [#134](https://github.com/kixel-ai/swole/pull/134) on `schema_version` 3).
- ✅ Emit the timing window (`sample`/`call`/`own`) on every timed run (`SWOLE_TIME=1`) and bump the harness wire `PROTOCOL` from 1 to 2 so an older harness fails loudly instead of silently skipping the guard (rejected: keeping `PROTOCOL` at 1 and skipping the guard when an older harness omits the window).

Decided 2026-12-17 (maintainer, `/quest-import`, [#382](https://github.com/kixel-ai/swole/issues/382)):

- ✅ Fold [#382](https://github.com/kixel-ai/swole/issues/382) into `bench-short-per-call-window.md` with timing window + per-call fallback reason on every `bench --report` v4 row (standalone and paired) and an `unresolved` verdict on mixed `sample`/`call` pairs, with no `Drop`-return warning or opt-in (rejected: fold + warn/opt-in on `Drop` returns, standalone quest, close). This supersedes the earlier 2026-12-13 note below that allowed mixed `sample`/`call` pairs above clock resolution to compare normally: per-call timing adds ~15–20 ns/call of clock-read overhead that `sample` timing does not, so mixed windows must never produce a directional verdict.

Implementation guidance:

- **Harness wire protocol (breaking; mark commit/PR title with `!`)**:
  - In `crates/swole/src/lib.rs`, emit the sampler's timing window (`sample`, `call`, or `own`) and its per-call fallback reason when `window == "call"` (distinguishing `Drop` output via `needs_drop::<O>()`, explicit `before`/`after` hooks, and by-value `setup`/dropped input in `Fresh`) unconditionally under `SWOLE_TIME=1` (today `PROFILES` at `crates/swole/src/lib.rs:270` is emitted only when `SWOLE_PROFILE=1`), and bump `PROTOCOL` from `1` to `2` in both `crates/swole/src/lib.rs` and `crates/cargo-swole/src/cargo.rs` (update protocol unit tests and `docs/reference.md`). Preserve intentional `Drop` return support (e.g., `-> Vec<u8>`) with no stderr warning or opt-in requirement.
  - In `crates/cargo-swole/src/bench.rs`, require every timed process under protocol 2 to declare its window (and per-call reason when `call`) and verify replicas on one side agree on it (alongside `alike`'s timer/throughput check).
- **Clock resolution, mixed windows, and threshold**:
  - Probe the host monotonic clock's actual tick resolution in `cargo-swole` without confusing clock-read latency for quantization: use `mach_timebase_info` on macOS (exact `numer/denom` Mach tick, e.g., `125/3` ns on Apple Silicon), `QueryPerformanceFrequency` on Windows, and on Linux combine `clock_getres(CLOCK_MONOTONIC)` with the hardware counter tick where coarse (such as reading `CNTFRQ_EL0` on Linux aarch64, or only treating an observed `Instant::now()` step as a quantized tick when repeated back-to-back reads return identical timestamps rather than measuring TSC/vDSO read latency of ~15–30 ns on x86_64).
  - Withhold a directional verdict (`Verdict::Unresolved`) in two cases:
    1. **Mixed `sample`/`call` pair** (superseding the earlier 2026-12-13 note that let mixed pairs compare when above clock resolution): whenever one side timed per-`sample` and the other timed per-`call` (for example, when one side returns a `Drop` type or adds an `after` hook while the other batches per-sample), keep both sides' durations and `change` visible for diagnosis but mark `"verdict": "unresolved"` with a clear mixed-window reason.
    2. **Per-call window near clock resolution**: whenever both sides use `window == "call"` and either side's per-call duration is under `tick_ns / PRACTICAL` (one clock tick exceeds the 2% verdict threshold, ~2.08 µs on Apple Silicon's 41.67 ns tick), because summing `iterations` independent per-call brackets keeps phase-locked or out-of-order bias at `O(tick_ns / call_ns)`. Leave matched `window == "sample"` pairs unaffected because their single bracket targets `SLICE` (1 ms) during calibration, and leave matched `window == "call"` pairs comfortably above `tick_ns / PRACTICAL` comparing normally.
- **Verdict, stdout, and `--report` (`schema_version` 4)**:
  - Add `Verdict::Unresolved` in `crates/cargo-swole/src/bench.rs`, bump `BENCH_SCHEMA_VERSION` from `3` to `4` in `crates/cargo-swole/src/metrics.rs`, and document the change in `docs/reference.md`.
  - In `--report` v4, record each measured side's timing window and per-call fallback reason (e.g., `windows` beside `timers` at `crates/cargo-swole/src/bench.rs:1666-1674`, carrying each side's `window` and `call` reason) on **every** row—standalone and paired—so downstream aggregators such as `kixel-ai/rind`'s `admin/bench-report` can detect mismatched windows across competing implementations in the same suite (such as `aws_lc_rs` returning a `Drop` zeroizing wrapper beside `rind` returning `()`).
  - On paired `unresolved` rows, keep `change`'s diagnostic `value`, `lower`, `upper`, and `unit`, set `"verdict": "unresolved"`, and include the structured unresolved reason (mixed window vs short per-call window with `clock_resolution_ns`) so consumers cannot treat it as `unchanged` or directional.
  - In stdout tables and progress summaries, clearly label unresolved rows (never `(unchanged)`, `faster`, or `slower`, and never ranked as `Moved`) and explain why in a note below the table.
  - Ensure `Times::flagged()` returns `false` for `Unresolved` and `until()`/`settled()` does not spend the full 3 s `CAP` chasing a verdict already known to be unresolved once calibrated.
- **Verification**:
  - Add unit and integration tests covering protocol 2 window + per-call fallback reason reporting (`Drop` output, `before`/`after` hooks, and by-value `setup`), standalone and paired `--report` v4 serialization (including JSON round-trip), unresolved verdict emission for both mixed `sample`/`call` pairs (even well above clock resolution) and short `call`/`call` pairs (using a controllable/coarse clock resolution in tests so the guard is exercised on Linux CI too), and non-triggering matched `sample`/`sample` and comfortably long `call`/`call` controls.
  - Validate on macOS Apple Silicon (e.g., `mini`) against the pinned [kixel-ai/rind#1971](https://github.com/kixel-ai/rind/pull/1971) M5 witness (with/without redundant `after = restore_dit`, an identical-binary control, and a comfortably long per-call control) and against a finer-timer Linux host.
- **Downstream follow-ups (breaking `schema_version` 4 and `PROTOCOL` 2)**:
  - File follow-up issues (or update per `AGENTS.md`) for affected consumers once this lands: `moq-dev/moq` (`bench/kuic.py` and `bench/kuic.test.py`, which assume `verdict` is `unchanged`/`slower`/`faster`), `moq-dev/kodecs` (`.github/workflows/nightly.yml` and [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), which pin `schema_version` and inspect `change.verdict`), `kixel-ai/rind` (including updating `admin/bench-report` to check `bench --report` v4 windows across competing implementations), `moq-dev/moq.pro`, and `kixel-ai/rust2`. Note in each downstream upgrade follow-up that raising `PROTOCOL` to 2 causes a PR bumping both runner and harness to fail its `swole sim main` comparison against a protocol-1 base, requiring a bypass or two-step rollout.

## Closes

- [#376](https://github.com/kixel-ai/swole/issues/376)
- [#382](https://github.com/kixel-ai/swole/issues/382)
