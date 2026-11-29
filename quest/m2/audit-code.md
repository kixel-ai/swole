# [L] Audit the code

## Goal

Run the `code` audit: `quest audit code` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

- Baseline: 2026-11-29 ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)). Its leftovers are [simplify-runner](/quest/m1/simplify-runner.md) and [preload-dedup](/quest/m1/preload-dedup.md); don't re-report them.
- Check first:
  - Every module is private, and clippy `-D warnings` already fails on dead items, so dead code hides only outside rustc's view. Look in the four preload sources `build.rs` compiles with rustc (`just clippy` fails on their warnings, which it forwards), in protocol strings between harness and runner, in `flake.nix` outputs, and in workflow steps.
  - Lint on macOS too (`nix develop --command just clippy` on mini, or the `macos` job in `check.yml`), and drop each `cfg_attr(not(target_os = "linux"), allow(dead_code))` one at a time to check it is still needed.
  - Before editing a file, check whether open PRs edit it. Fold simplifications in contended files into a follow-up that requires those PRs' quests.
  - Prove that no preload library's bytes changed (compare the four `.so` files in `target/*/build/cargo-swole-*/out`) unless a change means to move sim fingerprints.
- Exclusions, kept on purpose:
  - Protocol constants defined in both the harness and the runner, and the harness's own `rusage::Usage`, `heap::Counted`, and hand-written ELF walk in `perf::libc`. The harness stays small and never depends on the runner.
  - The non-Linux `cores` stub, `#[cfg(not(target_os = "linux"))]` bodies, and the crate-level `allow(dead_code)` off Linux in `cargo-swole/src/lib.rs`.
  - `trait Side` (one implementor plus the test `Fake`), and the `Counting`/`Profiling`/`Tracing` argument structs.
  - The three medians in `lib.rs`, `recorded.rs`, and `heap.rs`, which mean different things.
  - `Fingerprint::label` beside `Native::label`; sharing them would move every sim fingerprint.
  - Mixed-version paths for older harnesses. [kixel-ai/swole#67](https://github.com/kixel-ai/swole/pull/67)'s `drop-harness-skew` follow-up owns their removal.
  - The preload's copies across the crate boundary (`MARKER`, `SWOLE_INPUTS`), its `fd_path`/`decimal` (no core formatting there), `interpose.rs`'s own thread counting through dyld, and `#![cfg_attr(threads, allow(dead_code))]`.
  - `offcpu::Parsed`, which names its variants where `Option` would not.
  - Visibility wider than needed inside private modules, which costs nothing.
  - `flake.nix`'s `checks.quest-tree`, `packages.quest`, and `packages.cargo-swole`, which outside tooling may read.
  - The single-use `.github/actions/nix`, a convention shared with moq.
  - Test helpers repeated across `crates/cargo-swole/tests/*.rs`, which the tests audit owns.

## Audit

- code

## Scheduled

- 2026-12-06 - a week after the last run

## Required

- [m1](/quest/m1/README.md) - runs once per milestone
