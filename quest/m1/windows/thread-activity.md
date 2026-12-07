# [S] Detect active non-main threads on Windows without tripping on idle ntdll workers

## Goal

On Windows, `swole`'s harness labels a benchmark `threaded` only when a thread other than the benchmark's main thread actually executes work during a measured sample (catching spawned workers, pre-existing workers, and real OS threadpool callbacks), so an idle `ntdll` loader/threadpool worker injected under host CPU load no longer flakes single-threaded benchmarks like `alone`.

Non-goals: filtering threads by Win32 start address or `ntdll.dll` module name (which would hide benchmarks that genuinely run work on the Windows system threadpool); relying on a delayed startup baseline alone; relaxing the unelevated child boundary.

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#257](https://github.com/kixel-ai/swole/issues/257); explicitly deferred from [PR #244](https://github.com/kixel-ai/swole/pull/244#issuecomment-7465070205)):

- ✅ Replace the thread-ID-only `BASELINE` diff in `crates/swole/src/windows.rs` with per-thread execution observation across each measured sample (`QueryThreadCycleTime` or equivalent per-thread CPU accounting), keeping conservative fallback if an incidental thread actually runs during the window (rejected: ignoring `ntdll.dll` start addresses, which masks real system-threadpool benchmarks; delaying the startup snapshot, which still races under load; keeping the 4-of-5 loaded-host flake on `alone`).

Implementation guidance:

- First measure on the Windows host under CPU load how `QueryThreadCycleTime` behaves across a sample for three fixtures: (1) lone single-threaded (`alone`), (2) native workers (`spawned` and `handed`), and (3) a benchmark that actually schedules work onto the Windows system threadpool (`TrySubmitThreadpoolCallback` / `SubmitThreadpoolWork`).
- Update `crates/swole/src/windows.rs` (keeping `crates/swole` small per `AGENTS.md`) so a sample snapshots non-main threads' cycle counts before and after the measured window:
  - any thread created after the window starts that exits or accumulates cycles during the window marks the benchmark `threaded`,
  - any pre-existing non-main thread whose cycle count advances during the window marks the benchmark `threaded`,
  - an idle `ntdll` worker that was created before the sample and accumulates zero cycles during the measured window does not falsely label the benchmark `threaded`.
- Confirm `tests/etw.rs::counts_hardware_events_and_the_workers_of_each_call` passes reliably under host load without weakening its `alone` assertion, and add a Windows test covering a real OS threadpool benchmark so system-threadpool work is always labeled `threaded` and counted.

## Hosts

- windows - requires measuring Windows threadpool behavior and running Windows harness/ETW tests

## Required

- [Hardware counters in Windows bench through ETW](/quest/m1/windows/counters.md) - shares `crates/swole/src/windows.rs` and `tests/etw.rs`

## Closes

- [#257](https://github.com/kixel-ai/swole/issues/257)
