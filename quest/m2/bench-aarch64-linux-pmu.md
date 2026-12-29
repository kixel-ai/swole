# [S] Enable Linux hardware PMU counters in bench on aarch64 Linux

## Goal

`swole bench` on `aarch64-unknown-linux-gnu` opens and reports the standard Linux `perf_event_open` user-space hardware counters (`instructions:u`, `cycles:u`, `branches:u`, `branch-misses:u`, `cache-misses:u` and derived `IPC:u`/MPKI ratios) whenever the host exposes a PMU, degrading cleanly to wall-clock timing with `swole doctor` hints on VMs without PMU passthrough.

Non-goals: adding `swole inspect --native` sampling on `aarch64` Linux (requires ARM SPE/PMU precise-IP evaluation), adding `swole sim` on `aarch64`, or changing `x86_64` `bench` fingerprints.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ widen `perf::COUNTS` to `aarch64-unknown-linux-gnu` once `bench-aarch64-linux-preload` builds `threads.so` there, since `crates/cargo-swole/src/perf.rs:937` already defines `SYS_PERF_EVENT_OPEN = 241` for `aarch64`, `Pmu::find()` already enumerates `/sys/bus/event_source/devices/*/cpus` dynamically, and `crates/swole/src/perf.rs` is architecture-independent (rejected: leaving `aarch64` Linux `bench` wall-clock-only when Linux `perf_event_open` works natively).

1. **Widen `perf::COUNTS` and verify ARM64 PMU discovery (`crates/cargo-swole/src/perf.rs`, `crates/cargo-swole/src/doctor.rs`):**
   - Update `pub const COUNTS: bool` (`perf.rs:305`) from `cfg!(all(target_os = "linux", target_arch = "x86_64"))` to `cfg!(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"), target_env = "gnu"))` (matching where `threads.so` is built) and update the fallback error strings in `perf.rs` and `doctor.rs`.
   - Verify `Pmu::find()` (`perf.rs:399-445`) on real ARM64 Linux `/sys/bus/event_source/devices/` layouts (e.g., `armv8_pmuv3_0` / `armv8_pmuv3` with a single PMU or big.LITTLE heterogeneous PMUs, ensuring non-core uncore/CMN PMUs with `cpumask` are skipped and generic `PERF_TYPE_HARDWARE` events open cleanly with `extended = 0` on single-PMU hosts or `extended << 32` on heterogeneous hosts).
   - Keep `Sampling::precise()` (`inspect --native`) explicitly unsupported on `aarch64` Linux with a clear refusal message (not falling back to non-precise cycles).
2. **Update docs and tests:**
   - Update `README.md` and `docs/reference.md` where they state hardware counters in `bench` are `x86_64` Linux alone.
   - Add unit tests in `crates/cargo-swole/src/perf/test.rs` and `doctor/test.rs` covering ARM64 PMU sysfs layouts (homogeneous `armv8_pmuv3_0` and heterogeneous big.LITTLE) and VM no-PMU graceful degradation.
   - Verify on an `aarch64-unknown-linux-gnu` host (e.g., `azure-arm`, and a PMU-enabled ARM64 host if available) plus `just ci` on `x86_64` Linux and Windows cross-clippy.

## Hosts

- linux
- aarch64

## Required

- [Enable bench heap allocation and thread-detection preloads on aarch64 Linux](/quest/m2/bench-aarch64-linux-preload.md) - provides `threads.so` on `aarch64-unknown-linux-gnu`, required for calling-thread counter passes

## Related

- [Add permanent path/ASLR repeatability tests and aarch64 Linux CI](/quest/m2/repeatability-perturbation-and-aarch64-ci.md) - exercises `aarch64` Linux in `check.yml`
