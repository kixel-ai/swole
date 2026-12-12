# [M] Simplify bench perf counters to plain read() over basic hardware events

## Goal

Remove user-space `rdpmc` reading from `crates/swole/src/perf.rs` and remove Intel/AMD vendor top-down slot breakdown formulas and complex multi-pass PMU counter packing from `crates/cargo-swole/src/perf.rs`, replacing them with plain `perf_event_open` + `read()` over `bench`'s 1 ms batches for basic hardware counters (`instructions`, `cycles`, `branches`, `branch-misses`, `cache-misses`).

Non-goals: dropping hardware counters from `swole bench` completely; removing `swole inspect --native`'s PEBS/IBS sampling.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Drop `rdpmc` and Intel/AMD vendor top-down formulas; keep simple `perf_event_open` + `read()` for basic hardware counters (`instructions`, `cycles`, `branches`, `branch-misses`, `cache-misses`), cutting ~2.5k LOC across `perf.rs` and `crates/swole` (rejected: dropping `rdpmc` only while keeping vendor top-down formulas; keeping `perf.rs`, top-down formulas, and `rdpmc` as-is). With `swole quick` deleted, `bench` already measures 1 ms batches where `read()` overhead is negligible (<0.05%), and consumer CI only reads wall-clock `time`.

Implementation guidance:

- Remove `rdpmc` mmap page reading, `cap_user_rdpmc` probing, `<rdpmc>+<read>` protocol splitting, and Intel/AMD top-down event lists (`slots`, `de_no_dispatch_per_slot.*`, `ex_ret_ops`, 5-round top-down averaging, `cycles/ref-cycles`, TLB/L1i/L1d specialized passes) from `crates/cargo-swole/src/perf.rs` and `crates/swole/src/perf.rs`.
- Open standard `PERF_TYPE_HARDWARE` counters (`instructions`, `cycles`, `branches`, `branch-misses`, `cache-misses` where supported by the host PMU) with `perf_event_open`, fail loudly if any opened counter is multiplexed (`time_running < time_enabled`), and read them with `read()` around `bench` batches (keeping `inherit` support for threaded benchmarks).
- Shrink `crates/swole/src/perf.rs` to minimal `prctl` enable/disable + `read()` support so consumer `[dev-dependencies]` stays lean per `AGENTS.md`.
- Delete the harness's single-call count, `SWOLE_COUNTERS` without `SWOLE_ITERATIONS` (one counted call after one uncounted), which only `swole quick` launched; since [kixel-ai/swole#331](https://github.com/kixel-ai/swole/pull/331) every runner launch sets both, so the harness can require `SWOLE_ITERATIONS` beside `SWOLE_COUNTERS`.
- Update `fingerprint.rs`, `bench.rs`, `metrics.rs`, `diagnose.rs`, `doctor.rs`, `docs/reference.md`, and `crates/swole/README.md`, and verify `just ci` passes.
