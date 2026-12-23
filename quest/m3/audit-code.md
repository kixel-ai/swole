# [L] Audit the code

## Goal

All repository code (scripts, recipes, flags, and workflow steps included; dependencies excluded) earns its complexity. Find dead code outside rustc's view, duplicate logic (by body, not name), single-use layers, lint suppressions no longer needed on every target, comments that should be types or tests, and deprecated APIs due for removal. Land deletions and simplifications in the audit PR, file public API changes as follow-ups, and record kept items in the exclusions below.

## Plan

- Baseline: 2026-12-23 ([kixel-ai/swole#427](https://github.com/kixel-ai/swole/pull/427)); previous baseline was 2026-11-29 ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)).
- Check first:
  - Every module is private, and clippy `-D warnings` already fails on dead items, so dead code hides only outside rustc's view. Look in the preload sources `build.rs` compiles with rustc (`just clippy` fails on their warnings, which it forwards), in protocol strings between harness and runner, in `flake.nix` outputs, and in workflow steps.
  - Lint on macOS too (`nix develop --command just clippy` on mini, or the `macos` job in `check.yml`), and drop each module's `cfg_attr(not(target_os = "linux"), allow(dead_code))` in `cargo-swole/src/lib.rs` one at a time to check it is still needed. (Verified 2026-12-23 on `mini`: every remaining module-level `allow(dead_code)` in `lib.rs` and `Launch`'s still cover live-on-Linux-only items; `LIBRARY_PATH` now allows `dead_code` on Windows alone.)
  - Before editing a file, check whether open PRs edit it. Fold simplifications in contended files into a follow-up that requires those PRs' quests.
  - Prove that no preload library's bytes changed (compare the `.so` and `.dylib` files in `target/*/build/cargo-swole-*/out`) unless a change means to move sim fingerprints.
- Exclusions, kept on purpose:
  - Protocol constants defined in both the harness and the runner, and the harness's own `rusage::Usage`, `heap::Counted`, and hand-written ELF walk in `perf::libc`. The harness stays small and never depends on the runner.
  - The non-Linux `cores` stub and `#[cfg(not(target_os = "linux"))]` bodies.
  - `trait Side` (one implementor plus the test `Fake`), and the `Counting`/`Profiling`/`BenchProfiles` argument structs.
  - The three medians in `lib.rs`, `recorded.rs`, and `heap.rs`, which mean different things.
  - `Fingerprint::label` beside `Native::label`; sharing them would move every sim fingerprint.
  - The test preload's `decimal` (no core formatting there), `interpose.rs`'s own thread counting through dyld, and `#![cfg_attr(threads, allow(dead_code))]`.
  - Visibility wider than needed inside private modules, which costs nothing.
  - `flake.nix`'s `checks.quest-tree`, `packages.quest`, and `packages.cargo-swole`, which outside tooling may read.
  - The single-use `.github/actions/nix`, a convention shared with moq.
  - Test helpers repeated across `crates/cargo-swole/tests/integration/*.rs`, which the tests audit owns.

### Test coverage

Carried over from the removed `tests` audit.

Baseline, 2026-12-23 (line coverage, `cargo llvm-cov --workspace --all-targets --no-fail-fast`; fixtures' own builds are not instrumented, so the harness crate's numbers undercount):

- Method: `rust-minimal` ships no `llvm-tools`, so run `cargo-llvm-cov` from `nix shell nixpkgs#cargo-llvm-cov` inside `nix develop` with `LLVM_COV` and `LLVM_PROFDATA` set to `nixpkgs#llvmPackages_22.llvm`'s binaries (its version must equal `rustc -vV`'s LLVM) and `CARGO_TARGET_DIR` outside `target/`. Instrumentation inflates sim counts, so `builds_one_binary_for_every_mode_whatever_the_checkout_path` fails under it: read the profile with `cargo llvm-cov report --show-missing-lines`, not the test result.
- Total 79.1% of lines (43,417 lines). `cargo-swole` (in-process modules): callgrind 100%, hot 100%, sites 100%, test/libtest 100%, diagnose 99%, recorded 99%, fingerprint 98%, metrics 98%, attribution 98%, task_cache 98%, inputs 97%, heap 96%, test/cache 95%, compare 94%, cargo/test_targets 94%, cargo 94%, lib 92%, test 91%, check 91%, inspect 89%, test/packages 89%, bench 87%, inspect/native 83%, mapped_libc 83%, mbx 81%, test/process 80%, cores 79%, perf 77%, preload 76%, doctor 76%, sampling 73%. `swolesim`: trace 98%, sim 86%, mem 77%, mod 73%, jit 67%, heap 61%, signal 46%, state 32%, dispatch 28%, observe 18%, reactor/pipe 16%, reactor 14%, symbols 13%, process 10%, thread 9%, reactor/uring 3%, loader/reactor/inet/reactor/inet/udp/reactor/poll 0%. `test/sandbox` 31%, `test/preload` 0%. `swole-macros` 97%. `swole`: rusage 100%, recorded 96%, lib 74%, perf 18%, heap 0% (run only inside fixture binaries).
- Blind spots by design: the PMU and `perf_event_open` sampling paths (`bench.rs` counting, `perf.rs`, `sampling.rs`'s rings) run on no hosted CI runner. Spawned `swole __swolesim` worker subprocesses and `swole __test-batch` children inside Landlock + private mounts do not flush LLVM profile counters, so `swolesim` and `test/sandbox` underreport. macOS and Windows code (`macos.rs`, `test/preload.rs`, the Windows build) run in no Linux CI at all.
- Fix window for regression checks: fixes merged since `432a93f` (2026-12-23; fixes from 2026-11-29 through `432a93f` checked in #427).
- Wall-clock tests: `crates/cargo-swole/tests/integration/bench.rs` times real clocks on purpose (the `bench` role), so check its assertions hold when the host is loaded (verified 2026-12-23: all assertions use large conservative margins).

## Role

- advice

## Scheduled

- 2026-12-30 - a week after the last run

## Required

- [After m1](/quest/m2/README.md) - runs once per milestone
