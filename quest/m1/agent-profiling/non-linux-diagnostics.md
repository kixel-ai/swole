# [S] Clean up non-Linux host and doctor diagnostics

## Goal

On Windows and macOS, `swole doctor` and `swole bench` stop emitting Linux-only fields and Linux/Nix fix commands for unsupported checks, keep the non-Linux CPU model on one `host` line in `Native::describe`, and eliminate Windows `swole: fingerprint` vs table stream interleaving.

Non-goals: reintroducing Windows ETW counters or process-usage complexity removed by [windows-etw-and-injection](/quest/m0/prune/windows-etw-and-injection.md); changing Linux's `Native::describe` fingerprint format; adding new non-Linux PMU or Valgrind backends.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Keep Windows `user time` / `system time` in `--report` for parity with [kixel-ai/swole#231](https://github.com/kixel-ai/swole/pull/231) and preserve Windows' existing unconditional suppression of `CPUs busy` and `kernel time share` at every sample duration (`bench.rs:3514`), labeling sub-quantum `user time` / `system time` spreads in stdout/triage output when sample duration is below the Windows `GetProcessTimes` tick quantum (~15.6 ms) (rejected: omitting Windows `user`/`system` time conditionally; re-enabling `kernel time share` above one tick).
- ✅ Clean up non-Linux `doctor` and `bench` diagnostics: omit Linux/Nix `fix:` instructions on `State::Unsupported` checks when the OS itself lacks the feature (`valgrind`, `objdump` on Windows/macOS), stop emitting Linux-only `host` / stderr entries (`GLIBC_TUNABLES`, `kernel.perf_event_paranoid`, `CAP_PERFMON`, `PMUs`, `perf`) on non-Linux hosts, format single-line `model: <brand>` on non-Linux in `Native::describe` (accepting the intentional Windows/macOS native fingerprint change), and resolve Windows `swole: fingerprint` vs Markdown table stream interleaving.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ narrowed this quest after [windows-etw-and-injection](/quest/m0/prune/windows-etw-and-injection.md) stripped Windows `bench` to minimal wall-clock timing (dropping the Windows `GetProcessTimes` sub-quantum labeling piece while keeping non-Linux `doctor`, `Native::describe`, and Windows pipe ordering cleanups).

Implementation guidance:

- **`doctor.rs`:** on non-Linux hosts (`!cfg!(target_os = "linux")`), return `State::Unsupported` with no `fix` for `valgrind` (and for `objdump` when `inspect` itself requires Linux/Valgrind), rather than suggesting `install Valgrind 3.20 ... (a swole checkout's nix develop provides it)`.
- **Non-Linux `Native::describe` and stderr (`fingerprint.rs`, `perf.rs`, `bench.rs`):**
  - In `Native::describe`, emit `GLIBC_TUNABLES` only on `cfg!(target_os = "linux")` and format `model: {}` on one line on non-Linux (`!cfg!(target_os = "linux")`), leaving Linux's multi-line `/proc/cpuinfo` `model:\n{}` layout intact.
  - Gate Linux-only `kernel.perf_event_paranoid`, `CAP_PERFMON`, and Linux PMU/perf stderr lines in `perf.rs` / `bench.rs` to `cfg!(target_os = "linux")`.
- **Windows `swole: fingerprint` interleaving (`bench.rs`, `compare.rs`):** keep the fingerprint line ordered cleanly relative to stdout's Markdown table over Windows pipes without splitting the table header.
- Add unit tests covering non-Linux `doctor` unsupported checks having empty `fix` and non-Linux `Native::describe` single-line `model:` without `GLIBC_TUNABLES`.

## Required

- [Remove Windows ETW broker and DLL injection, keeping wall-clock bench](/quest/m0/prune/windows-etw-and-injection.md) - establishes the surviving minimal Windows `bench` surface before cleaning up non-Linux diagnostics

## Hosts

- windows - exercises Windows `Native::describe` and Windows pipe ordering
