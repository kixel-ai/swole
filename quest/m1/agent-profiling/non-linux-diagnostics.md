# [S] Clean up non-Linux host/doctor diagnostics and Windows sub-quantum CPU time

## Goal

On Windows and macOS, `swole doctor` and `swole bench` stop emitting Linux-only fields and Linux/Nix fix commands for unsupported checks, keep the Windows CPU model on one `host` line, flush `swole: fingerprint` without interleaving stdout tables, and gate Windows `GetProcessTimes` (`user time` / `system time`) findings when sample duration is below the OS tick quantum.

Non-goals: omitting Windows `user time` / `system time` from `--report` (preserve schema parity with [kixel-ai/swole#231](https://github.com/kixel-ai/swole/pull/231)); adding new non-Linux PMU or Valgrind backends.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Keep Windows `user time` / `system time` in `--report` for parity with [kixel-ai/swole#231](https://github.com/kixel-ai/swole/pull/231), while gating `kernel` time-share findings (and labeling sub-quantum spreads) when sample duration is below the Windows `GetProcessTimes` tick quantum (~15.6 ms) (rejected: omitting Windows `user`/`system` time conditionally; leaving sub-quantum findings ungated).
- ✅ Clean up non-Linux `doctor` and `bench` diagnostics: omit Linux/Nix `fix:` instructions on `State::Unsupported` checks when the OS itself lacks the feature (`valgrind`, `objdump` on Windows/macOS), stop emitting Linux-only `host` / stderr entries (`GLIBC_TUNABLES`, `kernel.perf_event_paranoid`, `CAP_PERFMON`, `PMUs`, `perf`) on non-Linux hosts, keep Windows `model:` on one `host` line, and flush stdout/stderr around `swole: fingerprint` so it never interleaves with the Markdown table.

Implementation guidance:

- **`doctor.rs`:** on non-Linux hosts (`!cfg!(target_os = "linux")`), return `State::Unsupported` with no `fix` for `valgrind` (and for `objdump` when `inspect` itself requires Linux/Valgrind), rather than suggesting `install Valgrind 3.20 ... (a swole checkout's nix develop provides it)`.
- **Non-Linux `host` and stderr (`perf.rs`, `fingerprint.rs`, `windows.rs`, `bench.rs`):** gate `GLIBC_TUNABLES`, `kernel.perf_event_paranoid`, `CAP_PERFMON`, and Linux PMU/perf diagnostic lines to `cfg!(target_os = "linux")` (keeping Windows's own `elevated:` / ETW summary on Windows). Collapse whitespace/newlines when formatting the Windows CPU `model:` string so `"model: Intel(R) Core(TM) Ultra 7 260K"` is one `host` entry rather than `"model:"` followed by a second element.
- **Fingerprint flush (`bench.rs`, `compare.rs`):** flush `stderr` after printing `swole: fingerprint ...` (and `stdout` before/after tables) so stdout and stderr never interleave on Windows pipes.
- **Windows sub-quantum `GetProcessTimes` gating (`windows.rs`, `diagnose.rs`):** compute or probe the Windows timer tick quantum (~15.6 ms, e.g. `GetSystemTimeAdjustment`) and suppress `kernel time share` findings (and mark the spread as sub-quantum where helpful) when a benchmark's sample window is shorter than the tick quantum, while keeping `user time` and `system time` values in `--report` and leaving `process cycles` (`QueryProcessCycleTime`) untouched.
- Add unit tests covering non-Linux `doctor` unsupported checks having empty `fix`, Windows single-line `model:` host formatting, and sub-quantum `kernel time share` gating in `diagnose.rs`.
