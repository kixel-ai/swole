# [M] Delete off-CPU tracefs tracing and bench cycles:pp function sampling

## Goal

Remove `bench` off-CPU/futex/lock `tracefs` tracing (`crates/cargo-swole/src/offcpu.rs`) and `bench` `cycles:pp` function profiling (`crates/cargo-swole/src/profile.rs`), keeping `swole inspect --native` (`crates/cargo-swole/src/inspect/native.rs`) intact for `perf_event_paranoid = 0` AVX-512/SIMD line and assembly attribution on Intel PEBS and AMD IBS.

Non-goals: removing `swole inspect --native` or `swole inspect` (Callgrind); removing basic `bench` hardware counters.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Keep `swole inspect --native` (684 LOC, useful at `perf_event_paranoid = 0` for AVX-512/SIMD paths in `rind` and `kodecs` that `sim` hides) and delete `offcpu.rs` (1,151 LOC), `profile.rs` (1,828 LOC), `bench-syscall-summary.md`, and `uncore-rapl.md` (rejected: deleting `inspect --native` as well; keeping `profile.rs` alongside `inspect --native`; keeping all privileged profiling features). `offcpu.rs` requires `perf_event_paranoid <= -1` plus a user-readable `tracefs` mount, and `profile.rs` has flawed cross-function AMD IBS attribution while duplicating `sim` function attribution.

Implementation guidance:

- Delete `crates/cargo-swole/src/offcpu.rs` and remove all off-CPU/futex/lock wait tracing from `bench.rs`, `metrics.rs`, `diagnose.rs`, `doctor.rs` (`offcpu_tracing`), `perf.rs` (Tier L-1 tracepoint probe), and `docs/reference.md`.
- Keep `bench::inspect` (the sampling runner `src/inspect/native.rs` invokes) and the minimal PEBS/IBS `Ring`/`Site`/`Samples` helpers used by `inspect/native.rs` and `perf.rs` (moving them into `inspect/native.rs` or a slim shared sampling module, and keeping `SWOLE_PROFILE` in `crates/swole` for `inspect --native`), then delete `crates/cargo-swole/src/profile.rs`'s standalone and paired `bench` function-sampling passes, `bench` `functions` tables/report fields, and paired-profile retry logic from `bench.rs` and `metrics.rs`.
- Scope `doctor.rs`'s `sampling` check to `inspect --native` alone, update tests and docs (`README.md`, `docs/reference.md`, `docs/agent-workflow.md`), and verify `just ci` passes.
