# [M] Emit ranked single-run investigation flags in stdout and reports

## Goal

Standalone `swole sim`, `swole quick`, and `swole bench` runs automatically flag ranked optimization opportunities (`findings`) per benchmark in stdout triage and `--report` JSON, turning raw counters into concrete areas for agents to investigate.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ add ranked single-run investigation `findings` to `diagnose.rs` covering existing metrics plus allocation histograms/`realloc` growth counts (rejected: keeping `diagnose.rs` limited to `<base>` regression causes only).

Implementation guidance:

- Extend `diagnose.rs` with a standalone `findings(measures, ...)` analyzer (alongside existing `<base>` `cause()`), emitting structured findings (`kind`, `severity`/`impact`, `summary`, `evidence`) into `--report` (additive, `schema_version: 1`) and surfacing concise flags in stdout triage:
  - **Heap & allocations**: high `alloc_churn` (`alloc_bytes / peak_live_bytes`), high `alloc_count`, high share of tiny allocations (`<=64B` from the histogram, flagging `SmallVec`/stack/arena candidates), and frequent `realloc` moves (flagging missing `Vec::with_capacity`). Report positive or negative `retained_bytes` neutrally by default (returning a `Vec` yields positive `retained_bytes` because the harness drops the return value after measurement, and dropping an input yields negative `retained_bytes`); flag memory accumulation/growth only when there is direct evidence that memory accumulates across calls.
  - **OS & memory**: major page faults (`> 0`), steady-state minor page faults (`> 0`, flagging `mmap`/`munmap` thrashing on >128 KiB temporary allocations), and high `dTLB`/`iTLB` MPKI.
  - **CPU & microarchitecture**: low IPC paired with dominant top-down bucket (`memory-bound`, `core-bound`, `frontend-bound`, `bad speculation`), high cache MPKI (`LL MPKI`, `L1d MPKI`, `L1i MPKI`), high branch miss rate / `branch MPKI`, high kernel instruction/time share, off-CPU / lock / futex contention (`CPUs busy < 0.9` or high wait times), hot-function code bloat (large ELF `.text` symbol paired with `I1 misses`), and super-linear `O(n²)` scaling classes.
- Respect sampled spreads in the correct direction: for above-threshold findings (high MPKI, churn, waits), require the lower bound to exceed the threshold; for below-threshold findings (such as `CPUs busy < 0.9` or low IPC), require the upper bound to be below the threshold. Keep thresholds well-documented and unit-tested.
- Keep `sim` counts, fingerprints, and `metrics.json` unchanged.

## Required

- [Fix alloc-site mismatches and collect allocation histograms](/quest/m1/agent-profiling/alloc-sites-and-histograms.md) - provides tiny-alloc size buckets and `realloc` move counts

## Related

- [Emit hot functions and callers in standalone sim reports](/quest/m1/agent-profiling/sim-hot-functions.md) - displays findings alongside top hot functions
- [Summarize syscalls per benchmark via tracefs in bench](/quest/m1/agent-profiling/bench-syscall-summary.md) - feeds unexpected syscall storms into findings
