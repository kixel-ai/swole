# [M] Build the runner on Windows and time bench by wall clock

## Goal

`cargo-swole` builds and its tests pass on native `x86_64-pc-windows-msvc`. On Windows, `swole bench` times each benchmark by wall clock, alone or paired with a base commit, beside what the process used: user and kernel CPU time, CPU cycles charged to the process, page faults, and peak working set. `swole quick`, `swole sim`, and `swole test` exit naming what they need. `just ci` runs clippy for `x86_64-pc-windows-msvc`, so a Linux-only change that breaks the Windows build fails before merge.

## Plan

- Gate the runner's Unix-only code (about 35 `std::os::unix` uses across `cargo.rs`, `inputs.rs`, `lib.rs`, `perf.rs`, `reuse.rs`, `sites.rs`, `test.rs`, `cores.rs`, `offcpu.rs`, `profile.rs`, and `fingerprint.rs`) behind `cfg(unix)`, giving Windows its own path where `bench` needs one: paths as `OsStr` without `OsStrExt` bytes, `reuse.rs`'s file identity and `FileExt` reads, and spawning without `exec` or process groups. `swole test` gets no Windows path: it fails at setup.
- The CPU's model on Windows: the CPUID brand string (leaves `0x8000_0002` through `0x8000_0004`), next to `fingerprint::cpu()`, which already reads CPUID (`fingerprint.rs`'s `model()` refuses Windows today).
- Process usage in the harness (`crates/swole/src/rusage.rs`) from `GetProcessTimes` (user and kernel time), `QueryProcessCycleTime` (cycles charged), and `GetProcessMemoryInfo` (`PageFaultCount`, `PeakWorkingSetSize`), declared with `extern "system"` like the Unix declarations, so the harness gains no dependency. Windows counts page faults without splitting minor from major, and it reports context switches only per thread through `NtQuerySystemInformation`: report what Windows measures under names that say so, rather than filling Linux's fields with guesses. Document the Windows set in the README's `bench` section.
- Paired runs with a base commit build the base in a Git worktree as on Linux; check that the worktree path and the build's input hashing work with Windows paths and line endings.
- `just ci`: add `x86_64-pc-windows-msvc` to `rust-toolchain.toml`'s `targets` (the dev shell builds its toolchain from that file) and run clippy for it with `--all-targets`. Clippy only checks, so it needs no MSVC linker.
- If [release-binaries](/quest/m1/release-binaries.md) landed first, delete the Windows `compile_error!` it added, so the release ships a Windows archive for `bench`.
- Verify on Windows: `swole bench` on this repository's benchmarks, alone and against a base commit, prints wall-clock times and the process-usage set; `quick` and `sim` exit naming what they need. As a second check, compare a benchmark's CPU time with `QueryProcessCycleTime` divided by the TSC frequency.

## Hosts

- windows - builds and runs the runner on native Windows

## Related

- [Prebuilt binaries](/quest/m1/release-binaries.md) - its Windows archive needs this build
