# [L] Audit the code

## Goal

All repository code (scripts, recipes, flags, and workflow steps included; dependencies excluded) earns its complexity. Find dead code outside rustc's view, duplicate logic (by body, not name), single-use layers, lint suppressions no longer needed on every target, comments that should be types or tests, and deprecated APIs due for removal. Land deletions and simplifications in the audit PR, file public API changes as follow-ups, and record kept items in the exclusions below.

## Plan

- Baseline: 2026-11-29 ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)). Its remaining leftovers are [fix-runner-scrub-and-cores-error](/quest/m1/fix-runner-scrub-and-cores-error.md) and [preload-dedup](/quest/m1/preload-dedup.md) (the broader `simplify-runner` grab-bag was retired 2026-12-10); don't re-report those two.
- Check first:
  - Every module is private, and clippy `-D warnings` already fails on dead items, so dead code hides only outside rustc's view. Look in the four preload sources `build.rs` compiles with rustc (`just clippy` fails on their warnings, which it forwards), in protocol strings between harness and runner, in `flake.nix` outputs, and in workflow steps.
  - Lint on macOS too (`nix develop --command just clippy` on mini, or the `macos` job in `check.yml`), and drop each module's `cfg_attr(not(target_os = "linux"), allow(dead_code))` in `cargo-swole/src/lib.rs` one at a time to check it is still needed.
  - Before editing a file, check whether open PRs edit it. Fold simplifications in contended files into a follow-up that requires those PRs' quests.
  - Prove that no preload library's bytes changed (compare the four `.so` files in `target/*/build/cargo-swole-*/out`) unless a change means to move sim fingerprints.
- Exclusions, kept on purpose:
  - Protocol constants defined in both the harness and the runner, and the harness's own `rusage::Usage`, `heap::Counted`, and hand-written ELF walk in `perf::libc`. The harness stays small and never depends on the runner.
  - The non-Linux `cores` stub and `#[cfg(not(target_os = "linux"))]` bodies.
  - `trait Side` (one implementor plus the test `Fake`), and the `Counting`/`Profiling`/`Tracing` argument structs.
  - The three medians in `lib.rs`, `recorded.rs`, and `heap.rs`, which mean different things.
  - `Fingerprint::label` beside `Native::label`; sharing them would move every sim fingerprint.
  - The preload's copies across the crate boundary (`MARKER`, `SWOLE_INPUTS`), its `fd_path`/`decimal` (no core formatting there), `interpose.rs`'s own thread counting through dyld, and `#![cfg_attr(threads, allow(dead_code))]`.
  - `offcpu::Parsed`, which names its variants where `Option` would not.
  - Visibility wider than needed inside private modules, which costs nothing.
  - `flake.nix`'s `checks.quest-tree`, `packages.quest`, and `packages.cargo-swole`, which outside tooling may read.
  - The single-use `.github/actions/nix`, a convention shared with moq.
  - Test helpers repeated across `crates/cargo-swole/tests/*.rs`, which the tests audit owns.

### Test coverage

Carried over from the removed `tests` audit.

Baseline, 2026-11-29 (line coverage, `cargo llvm-cov --workspace --all-targets --no-fail-fast`; fixtures' own builds are not instrumented, so the harness crate's numbers undercount):

- Method: `rust-minimal` ships no `llvm-tools`, so run `cargo-llvm-cov` from `nix shell nixpkgs#cargo-llvm-cov` inside `nix develop` with `LLVM_COV` and `LLVM_PROFDATA` set to `nixpkgs#llvmPackages_22.llvm`'s binaries (its version must equal `rustc -vV`'s LLVM) and `CARGO_TARGET_DIR` outside `target/`. Instrumentation inflates sim counts, so `counts_with_perf_counters_what_valgrind_does` and `builds_one_binary_for_every_mode_whatever_the_checkout_path` fail under it: read the profile with `cargo llvm-cov report --show-missing-lines`, not the test result.
- Total 83.8% of lines. `cargo-swole`: attribution 99%, callgrind 99%, diagnose 100%, sites 100%, recorded 99%, metrics 98%, compare 94%, inputs 95%, cargo 90%, heap 90%, lib 88%, inspect 88%, fingerprint 88%, preload 88%, cores 85%, perf 82%, bench 76%, offcpu 71%, profile 51%. `swole-macros` 99%. `swole`: lib 76%, perf and heap 3% and 0% (run only inside fixture binaries), recorded 96%, rusage 100%.
- Blind spots by design: the PMU, tracefs, and `perf_event_open` sampling paths (`bench.rs` counting, `offcpu.rs`, `perf.rs`, `profile.rs`'s rings, `cores.rs`'s governors) run on no hosted CI runner, and the tracepoint `format` text in `offcpu.rs`'s tests mirrors the kernel's but could not be compared with a real one (tracefs is unreadable without a grant). macOS and Windows code (`macos.rs`, the Windows build) run in no CI at all.
- Fix window for regression checks: fixes merged since 8fb0079 (2026-11-29).
- Wall-clock tests: `tests/bench.rs` times real clocks on purpose (the `bench` role), so check its assertions hold when the host is loaded.

## Role

- advice

## Scheduled

- 2026-12-06 - a week after the last run

## Required

- [m1](/quest/m1/README.md) - runs once per milestone
