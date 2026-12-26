# [S] Always preload bench thread tracking on Linux and fix macOS doctor stack_limit

## Goal

`swole bench` on GNU x86_64 Linux always loads `threads.so` even when perf counters are unavailable (so multi-threaded benchmarks with short-lived workers are never silently serialized onto 1 core on default Ubuntu/Debian or cloud VMs, and `--report` still records `threaded`), standalone `swole bench` emits a concise note when a `Window::Call` benchmark runs below clock resolution, and `swole doctor` reports `stack_limit` accurately on macOS instead of falsely claiming launch padding is Linux-only.

Non-goals: changing paired `bench` statistical verdicts or `PRACTICAL` thresholds; adding verbose per-`CallReasons` hint prose or rewriting `calibrate`/`each` error copy; changing `doctor`'s `sim_cpu_features` policy (tracked in [sim-output-units-and-doctor-signal](/quest/m2/sim-output-units-and-doctor-signal.md)).

## Plan

Decided 2026-12-26 (maintainer): ✅ decouple `threads.so` preloading from `perf.is_some()` in `bench.rs`, add a concise standalone short-per-call warning pointing to `swole sim`, and fix `doctor::stack()` on macOS (rejected: leaving `threads.so` disabled whenever `perf_event_paranoid > 2` or in PMU-less VMs, which silently breaks thread-widening for parallel benchmarks; maintaining per-`CallReasons` wording branches across standalone and paired notes).

Implementation guidance:

- **Unconditional `threads.so` preload on x86_64 Linux (`crates/cargo-swole/src/bench.rs`, `crates/cargo-swole/src/preload.rs`):**
  - Today `let preload = perf.map(|_| crate::preload::threads()).transpose()?;` skips `threads.so` whenever `perf` is unavailable (default `perf_event_paranoid = 4` on Ubuntu/Debian or cloud/CI VMs), even though `threads.so` needs zero PMU/privilege and `heap-threads.so` already loads without `perf`.
  - Load `threads.so` whenever built for the host (`#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]`, matching `heap::library()`), independent of `perf`.
  - Update `watched` / `seen` accounting so when `threads.so` watched every timed process, `seen` records `threaded: false | true` in `--report` even when perf counters did not run, and short-lived workers spawned and joined inside a timed call still trigger CPU widening.
- **Concise standalone short-per-call warning (`crates/cargo-swole/src/bench.rs`):**
  - In standalone (unpaired) `swole bench` output, emit a concise note below the table when any benchmark ran in `TimingWindow::Call(reasons)` with median duration below `clock_resolution_ns / PRACTICAL` (matching paired mode's exact threshold), naming the benchmark, its window (such as `call [output_drop]`), and `swole sim` for sub-microsecond work.
- **Fix `doctor::stack()` factual error on macOS (`crates/cargo-swole/src/doctor.rs`):**
  - `doctor::stack()` currently reports `State::Unsupported` with `"swole pads launches on Linux alone"` on macOS, contradicting `bench.rs` which pads launches to `LAUNCH` (960 KiB) on all `#[cfg(unix)]` hosts (Linux and macOS).
  - On `#[cfg(target_os = "macos")]`, check `libc::sysconf(libc::_SC_ARG_MAX)` against `LAUNCH` (reporting `State::Available` when `ARG_MAX` holds a padded launch, or `State::Denied` if smaller); report `State::Unsupported` (`"swole pads launches on Unix alone"`) only on non-Unix hosts (`Windows`).
- **Docs & tests (`docs/reference.md`, `crates/cargo-swole/src/bench.rs`, `crates/cargo-swole/src/doctor.rs`, `tests/integration/bench.rs`):**
  - Update `docs/reference.md` to document unconditional `threads.so` preloading on GNU x86_64 Linux even without perf counters, and the Doctor table's `stack_limit` entry for macOS.
  - Add unit tests for the standalone short-per-call note and `doctor::stack()`, plus a Linux test verifying `bench` loads `threads.so` and detects short-lived spawned threads (and widens CPU affinity / records `threaded`) even when `perf` is unavailable.

## Related

- [bench-sim-lifecycle-cleanup](/quest/m2/bench-sim-lifecycle-cleanup.md) - also edits `crates/cargo-swole/src/bench.rs`
- [sim-output-units-and-doctor-signal](/quest/m2/sim-output-units-and-doctor-signal.md) - also edits `crates/cargo-swole/src/doctor.rs`
