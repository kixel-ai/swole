# [L] SwoleSim threads, signals, and execve for --program

## Goal

SwoleSim supports multithreaded benchmarks (`clone`), guest signal delivery and `rt_sigreturn`, and `execve`/child-process following for `sim --program`, preserving `sim`'s rule that threaded benchmarks are resampled and labeled rather than reported as exact.

Non-goals: building a deterministic multithreaded scheduler to claim exactness on threaded workloads (resampled + labeled matches Valgrind's contract today).

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): keep Valgrind's conservative resample-and-label rule for threaded benchmarks while achieving full workload compatibility before cutover.

Implementation guidance:

- **Threads (`clone`):** allocate a per-thread translator context (building on `core.md`'s non-fixed scratch layout) and synchronize shared code-cache lookups/translations and arena allocations across guest threads. Keep `sim`'s threaded detection so any benchmark where another thread ran is resampled (`SAMPLES`) and labeled `threaded`, never reported as exact.
- **Signals and `rt_sigreturn`:** install translator signal handlers so synchronous signals (such as stack guard-page `SIGSEGV` or benchmark-raised `SIGUSR1`/`SIGALRM`) are delivered cleanly to guest-registered handlers by constructing a guest signal frame at a translated block boundary and restoring guest state on `rt_sigreturn`.
- **`execve` and `--program`:** intercept `execve` (and `fork`/`vfork` + `execve` patterns used by `sim --program` wrapper commands) to re-enter SwoleSim's loader in place so benchmarks running inside an external command are translated and counted end-to-end.
- Verify with integration tests under `SWOLE_SIM_BACKEND=swolesim`:
  - `crates/swole/benches/fixture.rs`'s `spawned` and `handed` multithreaded fixtures run and are labeled `threaded`,
  - a benchmark that installs and triggers a signal handler (and stack guard / `SIGUSR1`) completes and restores registers cleanly,
  - `swole sim --program` runs a multi-process/shell-launched benchmark end-to-end.

## Hosts

- linux - x86_64 Linux runtime lifecycle

## Required

- [Core SwoleSim translator, single-pass heap, and opt-in sim integration](/quest/m1/swole-sim/core.md) - supplies the translator and per-thread scratch layout

## Related

- [#256](https://github.com/kixel-ai/swole/issues/256)
