# Native Windows bench: wall clock, hardware counters, and allocations

## Goal

`swole bench` measures benchmarks on native x86_64 Windows (not WSL), alone or paired with a base commit: wall-clock time beside what the process used, hardware counters (instructions, cycles, branch and cache misses) when swole runs elevated, and heap allocation counts, so Windows-specific performance can be measured where it runs. `swole quick`, `swole sim`, and `swole test` fail on Windows, naming what they need.

Non-goals: WSL; `sim` on Windows (Valgrind has no Windows port, and `sim`'s fingerprint is x86_64 Linux's); `quick` on Windows; porting `swole test`; a third-party kernel driver; aarch64 Windows.

## Plan

Decided 2026-12-01 (maintainer, `/quest-plan`):

- ✅ Goal: full `bench` parity with Linux's no-privilege and privileged tiers, adding hardware counters and allocation counts to wall clock and process usage (rejected: `bench` parity with macOS alone, i.e. wall clock and process usage; adding counters without allocations; dropping Windows and keeping [release-binaries](/quest/m1/release-binaries.md)'s `compile_error!` on Windows).
- ✅ Counters through ETW: a system-logger trace session attaches per-CPU PMC values to each context-switch event (`TraceSetInformation` with `TracePmcCounterListInfo` and `TracePmcEventListInfo`), and swole sums each benchmark thread's deltas. It needs an elevated process and no driver. Unelevated, `bench` times by wall clock and says why, as Linux does without `CAP_PERFMON` (rejected: programming the PMU through a third-party MSR driver such as Intel PCM's or WinRing0, which is on Microsoft's vulnerable-driver blocklist; no counters for now).
- ✅ Allocations through an injected DLL: the runner starts the benchmark process suspended, loads a swole DLL that `cargo-swole`'s `build.rs` builds (Windows' counterpart of the Linux preload and the macOS interposer, so the harness stays small), and the DLL rewrites the `HeapAlloc`, `HeapReAlloc`, and `HeapFree` import entries of every loaded module (rejected: inline-hooking ntdll's `RtlAllocateHeap` family with a trampoline, which catches the OS's own allocations but needs a hooking dependency and breaks more easily across Windows builds; having the harness patch its own executable's imports, which grows the harness against `AGENTS.md` and misses DLLs' allocations).
- ✅ `quick` fails on Windows, as on macOS, since besides counters it promises pinned inputs, which would need a clock and randomness shim (rejected: adding that shim to the injected DLL and running `quick` on ETW instruction counts).
- ✅ `swole test` fails on Windows: its Unix-only code goes behind `cfg(unix)` (rejected: porting it with job objects and copies instead of symlinks in this epic).
- ✅ Breakage signal: `just ci` runs clippy for `x86_64-pc-windows-msvc` from Linux before every merge, and a GitHub-hosted Windows job runs the tests after landing, which the org rules allow for a public repository's jobs that nothing waits on (rejected: cross-clippy alone; a Windows host in the Kixel Quest merge queue).

Windows hosts can't run the Nix dev shell, so `just ci` doesn't run there: on Windows, run `cargo clippy` and `cargo test` with the rustup toolchain `rust-toolchain.toml` pins, and run `just ci` from a Linux host or over SSH before pushing.

Agent decisions (from the plan PR's review):

- One milestone, m1, since nothing in m0 waits on Windows. [build](/quest/m1/windows/build.md) lands first because the other three quests need a runner that compiles on Windows.
- The hosted Windows job runs in `check.yml` on each push to `main`, beside its `macos` job and sharing its coalescing and cache steps, rather than as a nightly: it reports a break within one landing, and needs no schedule or skip logic of its own.
- Only the ETW session runs elevated. Cargo, build scripts, and benchmarks never inherit administrator rights, as on Linux no benchmark inherits `CAP_PERFMON`: a paired run builds a branch's `build.rs` and runs its benchmarks, which may come from a pull request.
- Windows support means x86_64 Windows: aarch64 Windows keeps failing to build with a `compile_error!` naming what it lacks, since the CPU model, counters, and allocation DLL are all x86_64's.

## Related

- [Prebuilt binaries](/quest/m1/release-binaries.md) - ships a Windows archive once `bench` runs there
