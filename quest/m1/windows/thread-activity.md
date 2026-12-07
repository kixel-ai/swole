# [S] Detect active non-main threads on Windows without tripping on idle ntdll workers

## Goal

On Windows, `swole`'s timing and ETW measurement windows label a benchmark `threaded` only when a thread other than the benchmark's main thread actually executes work during a measured sample (catching spawned-and-joined workers, pre-existing workers, and real OS threadpool callbacks), while preserving Windows heap-pass setup-thread tracking (`inject.rs` `DLL_THREAD_ATTACH`), so an idle `ntdll` loader/threadpool worker injected under host CPU load no longer flakes single-threaded benchmarks like `alone`.

Non-goals: filtering threads by Win32 start address or `ntdll.dll` module name (which would hide benchmarks that genuinely run work on the Windows system threadpool); relying on a delayed startup baseline or live-thread-ID snapshots alone; changing Windows heap-pass setup-thread detection (`after` fixture); relaxing the unelevated child boundary.

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#257](https://github.com/kixel-ai/swole/issues/257); explicitly deferred from [PR #244](https://github.com/kixel-ai/swole/pull/244#issuecomment-7465070205)):

- ✅ Replace the thread-ID-only `BASELINE` diff in `crates/swole/src/windows.rs` for timing/ETW windows with execution-based detection that catches both persistent and short-lived exited workers (comparing `QueryProcessCycleTime` delta, which includes exited threads, against the main thread's `QueryThreadCycleTime` delta, paired with ETW scheduling/lifecycle evidence when ETW is active), keeping `bench.rs:906`'s conservative unknown-coverage reporting when snapshots alone cannot prove absence and preserving `inject.rs`'s setup-thread tracking for heap counts (rejected: ignoring `ntdll.dll` start addresses, which masks real system-threadpool benchmarks; diffing only before/after live thread snapshots, which misses workers that start and exit inside one sample such as `spawned`; delaying the startup snapshot, which still races under load; keeping the 4-of-5 loaded-host flake on `alone`).

Implementation guidance:

- First measure on the Windows host under CPU load how `QueryProcessCycleTime` delta vs main-thread `QueryThreadCycleTime` delta and ETW scheduling/lifecycle events behave across a sample for four controls: (1) lone single-threaded (`alone`), (2) worker spawned and joined inside the call (`spawned`), (3) pre-existing worker (`handed`), and (4) a benchmark that schedules work onto the Windows system threadpool (`TrySubmitThreadpoolCallback` / `SubmitThreadpoolWork`).
- Scope the change strictly to timing and ETW windows (`crates/swole/src/windows.rs` and `etw.rs`, keeping `crates/swole` small per `AGENTS.md`):
  - **When ETW is active:** use ETW context-switch / thread-lifecycle evidence inside each measured window to detect any non-main thread that ran (including `spawned` workers that exit inside the window and OS threadpool workers), rather than letting an idle `ntdll` worker that never ran inside the window trip the harness's live-thread snapshot.
  - **In the harness (including unelevated timing passes):** compare the process's `QueryProcessCycleTime` delta (which retains cycles from threads that exited during the window) against the main thread's `QueryThreadCycleTime` delta (accounting for any measured measurement-call skew from the spike above, or checking non-main thread cycle deltas) so an idle `ntdll` worker accumulating zero cycles does not falsely flag `alone`, while `spawned`, `handed`, and OS threadpool workers are caught. Retain `bench.rs:906`'s `"thread coverage unknown"` behavior whenever unelevated execution cannot prove no short-lived worker ran.
  - **Heap allocation passes:** leave `inject.rs`'s `DLL_THREAD_ATTACH` setup-thread tracking untouched so a setup worker that allocates and exits before the measured call (the `after` fixture in `crates/swole/benches/allocs.rs`) continues to mark the process-wide heap pass sampled.
- Confirm `tests/etw.rs::counts_hardware_events_and_the_workers_of_each_call` passes reliably under host load without weakening its `alone` assertion, keep the Windows `after` heap-pass test passing, and add a Windows test covering a real OS threadpool benchmark so system-threadpool work is always labeled `threaded` and counted.

## Hosts

- windows - requires measuring Windows threadpool behavior and running Windows harness/ETW tests

## Required

- [Hardware counters in Windows bench through ETW](/quest/m1/windows/counters.md) - shares `crates/swole/src/windows.rs` and `tests/etw.rs`

## Closes

- [#257](https://github.com/kixel-ai/swole/issues/257)
