# [M] Summarize syscalls per benchmark via tracefs in bench

## Goal

On Linux hosts with tier L-1 (`CAP_PERFMON` or `kernel.perf_event_paranoid <= -1` and readable `tracefs`), `swole bench` summarizes per-benchmark syscall counts and total syscall time by syscall name in `--report` and flags unexpected hot-path syscalls (such as `mmap`, `munmap`, `madvise`, `futex`, `clock_gettime`, `getrandom`, or I/O storms) in single-run investigation findings.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ collect tracefs syscall summaries in `bench` by reusing `offcpu.rs`'s tracepoint ring machinery (rejected: deferring syscall attribution).

Implementation guidance:

- Reuse `offcpu.rs`'s `tracefs` probe, per-CPU ring-buffer handover, and `SWOLE_PROFILE=1` clock-bracketed `prctl` windows (`sys_enter_prctl` / `sys_exit_prctl`), adding `raw_syscalls:sys_enter` and `raw_syscalls:sys_exit`. Keep syscall tracing gated to `x86_64` Linux (matching `offcpu.rs`'s existing `#[cfg(all(target_os = "linux", target_arch = "x86_64"))]` gate) and emit a clear note on non-x86_64 Linux hosts rather than applying x86_64 syscall numbers on other architectures.
- Keep the pass separate from wall-clock timing and hardware counter passes, and preserve fail-closed ring-loss checks (scaling sample counts down if a high-syscall benchmark risks filling the ring buffer, failing loudly if no lossless sample completes).
- Exclude the harness's own bracketing `prctl` syscalls from the reported per-call summary.
- Record per-call syscall counts and durations in `--report` (`syscalls`, additive, `schema_version: 1`) and feed hot-path syscall anomalies into `diagnose.rs` findings.
- Add tests exercising a benchmark that issues known syscalls (such as `getpid` or `mmap`/`munmap`) on L-1 hosts, plus unit tests for ring-event accounting and syscall-number formatting.

## Hosts

- linux - uses Linux `tracefs` raw syscall tracepoints on x86_64

## Required

- [Emit ranked single-run investigation flags in stdout and reports](/quest/m1/agent-profiling/single-run-findings.md) - provides the standalone `diagnose.rs` findings analyzer
- [Add swole doctor and structured degraded-host hints](/quest/m1/agent-profiling/doctor.md) - reports `tracefs` readiness
