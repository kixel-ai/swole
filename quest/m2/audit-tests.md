# [M] Audit test coverage

## Goal

Run the `tests` audit: `quest audit tests` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Baseline, 2026-11-29 (line coverage, `cargo llvm-cov --workspace --all-targets --no-fail-fast`; fixtures' own builds are not instrumented, so the harness crate's numbers undercount):

- Method: `rust-minimal` ships no `llvm-tools`, so run `cargo-llvm-cov` from `nix shell nixpkgs#cargo-llvm-cov` inside `nix develop` with `LLVM_COV` and `LLVM_PROFDATA` set to `nixpkgs#llvmPackages_22.llvm`'s binaries (its version must equal `rustc -vV`'s LLVM) and `CARGO_TARGET_DIR` outside `target/`. Instrumentation inflates sim counts, so `counts_with_perf_counters_what_valgrind_does` and `builds_one_binary_for_every_mode_whatever_the_checkout_path` fail under it: read the profile with `cargo llvm-cov report --show-missing-lines`, not the test result.
- Total 83.8% of lines. `cargo-swole`: attribution 99%, callgrind 99%, diagnose 100%, sites 100%, recorded 99%, metrics 98%, compare 94%, inputs 95%, cargo 90%, heap 90%, lib 88%, inspect 88%, fingerprint 88%, preload 88%, cores 85%, perf 82%, bench 76%, offcpu 71%, profile 51%. `swole-macros` 99%. `swole`: lib 76%, perf and heap 3% and 0% (run only inside fixture binaries), recorded 96%, rusage 100%.
- Blind spots by design: the PMU, tracefs, and `perf_event_open` sampling paths (`bench.rs` counting, `offcpu.rs`, `perf.rs`, `profile.rs`'s rings, `cores.rs`'s governors) run on no hosted CI runner, and the tracepoint `format` text in `offcpu.rs`'s tests mirrors the kernel's but could not be compared with a real one (tracefs is unreadable without a grant). macOS and Windows code (`macos.rs`, the Windows build) run in no CI at all.
- Fix window for regression checks: fixes since 2026-11-01. Of 66 non-merge `fix` commits, 22 added no assertion or test; the `test-fail-closed-paths` quest owns those whose guards stay untested.
- Wall-clock tests: `tests/bench.rs` times real clocks on purpose (the `bench` role). Its flakes are owned by their fixes: the estimated-clock assertion by [PR #81](https://github.com/kixel-ai/swole/pull/81), and the one-CPU spread by [bench-spread-floor](/quest/m1/bench-spread-floor.md).

## Audit

- tests

## Scheduled

- 2026-12-06 - a week after the last run

## Required

- [m1](/quest/m1/README.md) - runs once per milestone
