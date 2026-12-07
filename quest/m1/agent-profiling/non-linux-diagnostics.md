# [S] Clean up non-Linux host/doctor diagnostics and Windows sub-quantum CPU time

## Goal

On Windows and macOS, `swole doctor` and `swole bench` stop emitting Linux-only fields and Linux/Nix fix commands for unsupported checks, keep the Windows CPU model on one `host` line in `Native::describe`, eliminate Windows `swole: fingerprint` vs table stream interleaving, and label sub-quantum Windows `GetProcessTimes` (`user time` / `system time`) spreads while preserving Windows' existing unconditional suppression of `CPUs busy` and `kernel time share`.

Non-goals: omitting Windows `user time` / `system time` from `--report` (preserve schema parity with [kixel-ai/swole#231](https://github.com/kixel-ai/swole/pull/231)); re-enabling Windows `kernel time share` or `CPUs busy` above one OS tick (preserve `bench.rs:3514`'s unconditional suppression at every sample duration); changing Linux's `Native::describe` fingerprint format; adding new non-Linux PMU or Valgrind backends.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Keep Windows `user time` / `system time` in `--report` for parity with [kixel-ai/swole#231](https://github.com/kixel-ai/swole/pull/231) and preserve Windows' existing unconditional suppression of `CPUs busy` and `kernel time share` at every sample duration (`bench.rs:3514`), labeling sub-quantum `user time` / `system time` spreads in stdout/triage output when sample duration is below the Windows `GetProcessTimes` tick quantum (~15.6 ms) (rejected: omitting Windows `user`/`system` time conditionally; re-enabling `kernel time share` above one tick).
- ✅ Clean up non-Linux `doctor` and `bench` diagnostics: omit Linux/Nix `fix:` instructions on `State::Unsupported` checks when the OS itself lacks the feature (`valgrind`, `objdump` on Windows/macOS), stop emitting Linux-only `host` / stderr entries (`GLIBC_TUNABLES`, `kernel.perf_event_paranoid`, `CAP_PERFMON`, `PMUs`, `perf`) on non-Linux hosts, format single-line `model: <brand>` on non-Linux in `Native::describe` (accepting the intentional Windows/macOS native fingerprint change), and resolve Windows `swole: fingerprint` vs Markdown table stream interleaving.

Implementation guidance:

- **`doctor.rs`:** on non-Linux hosts (`!cfg!(target_os = "linux")`), return `State::Unsupported` with no `fix` for `valgrind` (and for `objdump` when `inspect` itself requires Linux/Valgrind), rather than suggesting `install Valgrind 3.20 ... (a swole checkout's nix develop provides it)`.
- **Non-Linux `Native::describe` and stderr (`fingerprint.rs`, `perf.rs`, `bench.rs`):**
  - In `Native::describe` (`crates/cargo-swole/src/fingerprint.rs:621-646`), emit `GLIBC_TUNABLES` only on `cfg!(target_os = "linux")` and format `model: {}` on one line on non-Linux (`!cfg!(target_os = "linux")`), leaving Linux's multi-line `/proc/cpuinfo` `model:\n{}` layout intact. Because `Native::label()` hashes `describe()` (`fingerprint.rs:650-654`), this intentionally updates Windows and macOS native fingerprints so `host` in `--report` (`metrics.rs:323`) carries clean single-line entries without Linux fields.
  - Gate Linux-only `kernel.perf_event_paranoid`, `CAP_PERFMON`, and Linux PMU/perf stderr lines in `perf.rs` / `bench.rs` to `cfg!(target_os = "linux")` (keeping Windows's own `elevated:` / ETW summary on Windows).
- **Windows `swole: fingerprint` interleaving (`bench.rs`, `compare.rs`):** diagnose why `eprintln!("swole: fingerprint ...")` (`bench.rs:995`) interleaved mid-line with stdout's Markdown table over Windows pipes (two uncoordinated streams merged by the caller/pipe), and keep the fingerprint line ordered cleanly relative to the table (for example printing the status/fingerprint consistently or flushing/ordering without splitting the table header).
- **Windows sub-quantum `GetProcessTimes` labeling (`windows.rs`, `bench.rs`):** keep `bench.rs:3514`'s unconditional suppression of `CPUs busy` and `kernel time share` on Windows at every duration intact (including the 16 ms test). Probe the Windows timer tick quantum (e.g. `GetSystemTimeAdjustment`, ~15.6 ms) and annotate sub-quantum `user time` / `system time` spreads in stdout/triage output when a benchmark's sample window is shorter than one tick, while keeping the raw measures in `--report` and leaving `process cycles` (`QueryProcessCycleTime`) untouched.
- Add unit tests covering non-Linux `doctor` unsupported checks having empty `fix`, non-Linux `Native::describe` single-line `model:` without `GLIBC_TUNABLES`, and Windows sub-quantum `user time` / `system time` labeling while preserving `leaves_out_how_windows_split_and_kept_the_cpus_busy`.

## Hosts

- windows - exercises Windows `GetProcessTimes` / `GetSystemTimeAdjustment`, Windows `Native::describe`, and Windows pipe ordering
