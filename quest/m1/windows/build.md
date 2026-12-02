# [M] Build the runner on Windows and time bench by wall clock

## Goal

`cargo-swole` builds and its tests pass on native `x86_64-pc-windows-msvc`. On Windows, `swole bench` times each benchmark by wall clock, alone or paired with a base commit, beside what the process used: user and kernel CPU time, CPU cycles charged to the process, page faults, and peak working set, and labels a benchmark that ran beside other threads, as Linux does. `swole quick`, `swole sim`, and `swole test` exit naming what they need, and other Windows targets (aarch64) fail to build with a `compile_error!` naming what they lack. `just ci` runs clippy for `x86_64-pc-windows-msvc`, so a Linux-only change that breaks the Windows build fails before merge.

## Plan

- Gate every `std::os::unix` use in `crates/cargo-swole/src` and its `tests` (including `test/process.rs`, `tests/run.rs`, and `tests/test.rs`) behind `cfg(unix)`, giving Windows its own path where `bench` needs one: paths as `OsStr` without `OsStrExt` bytes, and spawning without `exec` or process groups. Result reuse needs no Windows path: `reuse.rs` already returns `None` off Linux and `bench` never reuses, so gate its ELF and file-identity reads rather than porting them. `swole test` gets no Windows path: it fails at setup.
- The CPU's model on Windows: the CPUID brand string (leaves `0x8000_0002` through `0x8000_0004`), next to `fingerprint::cpu()`, which already reads CPUID (`fingerprint.rs`'s `model()` refuses Windows today).
- Process usage in the harness (`crates/swole/src/rusage.rs`) from `GetProcessTimes` (user and kernel time, noting its 15.625 ms default tick granularity), `QueryProcessCycleTime` (invariant-TSC cycles charged to the process, kept in its own unit without conflating with ETW PMU `TotalCycles` or dividing by TSC frequency), and `GetProcessMemoryInfo` (`PageFaultCount`, `PeakWorkingSetSize`), declared with `extern "system"` like the Unix declarations, so the harness gains no dependency. Windows counts page faults without splitting minor from major, and it reports context switches only per thread through `NtQuerySystemInformation`: report what Windows measures under names that say so, rather than filling Linux's fields with guesses. Document the Windows set in the README's `bench` section.
- Threads: off Linux and macOS, `threads()` returns `Ok(1)` and `started()` returns `None` (`crates/swole/src/lib.rs`), so a threaded benchmark would go unlabeled. Give Windows a `threads()` (Toolhelp32 or `NtQuerySystemInformation`) that tracks the baseline TID set (or filters `ntdll!TppWorkerThread` loader/threadpool workers) instead of waiting 30-60s for idle pool threads to exit or taking a scalar count that cancels out when a loader worker exits while a benchmark worker starts. Because a pair of thread snapshots alone can still miss a short-lived worker started and joined inside a call, report thread coverage as unknown (never silent single-threaded) when snapshots are all the runner observed. [allocs](/quest/m1/windows/allocs.md) adds `started()` from its DLL.
- Paired runs with a base commit build the base in a Git worktree as on Linux; check that the worktree path and the build's input hashing work with Windows paths and line endings.
- `just ci`: add `x86_64-pc-windows-msvc` to `rust-toolchain.toml`'s `targets` (the dev shell builds its toolchain from that file) and run clippy for it with `--all-targets`. Clippy checks without linking the crates, but it runs build scripts: `cargo-swole`'s `build.rs` must keep building nothing it would need an MSVC linker for when `TARGET` is Windows.
- If [release-binaries](/quest/m1/release-binaries.md) landed first, narrow its Windows `compile_error!` to non-x86_64 Windows, so the release ships an x86_64 Windows archive for `bench`.
- Verify on Windows (updated 2026-12-01 per [kixel-ai/swole#101](https://github.com/kixel-ai/swole/issues/101) and [kixel-ai/swole#100](https://github.com/kixel-ai/swole/issues/100)): `swole bench` on this repository's benchmarks, alone and against a base commit, prints wall-clock times and the process-usage set, and labels a benchmark that spawns a thread (reporting unknown thread coverage when only snapshots were observed); `quick` and `sim` exit naming what they need. Validate user/kernel CPU time independently of `QueryProcessCycleTime` using two single-threaded fixtures of comparable wall duration over windows long enough for the 15.625 ms OS accounting clock to advance: one CPU-bound fixture that accumulates substantial CPU time, and one blocked fixture that accumulates little.

## Hosts

- windows - builds and runs the runner on native Windows

## Closes

- [#101](https://github.com/kixel-ai/swole/issues/101)

## Related

- [Prebuilt binaries](/quest/m1/release-binaries.md) - its Windows archive needs this build
- [Windows consumers](/quest/m1/windows/consumers.md) - verifies paired `bench` reports on `moq` and `rind`
