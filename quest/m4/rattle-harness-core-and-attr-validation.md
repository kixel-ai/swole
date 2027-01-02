# [S] Rewrite swole harness core and #[bench] attribute validation in Rattle

## Goal

Move the pure harness core of `crates/swole` (`iterations.rs`, `recorded.rs` state machine and `const` name validation, `throughput.rs`, `SWOLE_PROTOCOL` v3 record formatting, and window/rusage math) and the shared `#[bench]` attribute option/conflict validation of `crates/swole-macros` into proven native Rattle crates (`rattle/swole_harness_core` and `rattle/swole_attr`), materializing them via `snek rs materialize` so `crates/swole` keeps its exact zero-extra-dependency crates.io footprint and `crates/swole-macros` shrinks to a thin Rust `proc-macro` ABI shell.

Non-goals: removing `crates/swole` or `crates/swole-macros` from crates.io (Rust consumers such as `kixel-ai/rind` require the `#[bench]` proc-macro and `inventory` link-section registration); changing `#[bench]` user syntax, `SWOLE_PROTOCOL` v3 wire output, or `_lint-swole-dependencies` (`swole` must still depend strictly on `inventory` and `swole-macros` with zero `libc`/`serde`); building the native Rattle `#[bench]` harness (handled in [native-rattle-benchmark-target-support](/quest/m4/native-rattle-benchmark-target-support.md)).

## Plan

1. **Create `rattle/swole_harness_core` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `Counter`/`Peak` name validation (`1..=28` bytes `[a-z0-9_]`, reserved-name refusal, overflow/misuse state machine), `Iterations` range splitting and short-loop verification, `WithThroughput` encoding, `SWOLE_PROTOCOL` v3 stdout line formatting, and `rusage`/window delta arithmetic.
   - Ensure `mir2rs` output compiles cleanly under `crates/swole` with zero extra Cargo dependencies (no `libc`, `serde`, or runtime crate outside materialized `.rs`) and keeps `crates/swole`'s `.crate` package well below `10 MiB`.
2. **Create `rattle/swole_attr` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `#[bench(...)]` option validation rules (valid keys `args`/`setup`/`each`/`before`/`after`/`self_timed`/`bytes`/`items`, mutually exclusive option checks, duplicate-key refusals, and signature-shape validation matrix) so Rust `swole-macros` and future native Rattle `#[bench]` registration enforce one shared specification.
3. **Materialize & shrink Rust shells:**
   - Materialize `swole_harness_core` into `crates/swole` keeping only the irreducible Rust crates.io shell (`inventory::collect!`/`Bench` glue, raw OS FFI shims `perf.rs`/`rusage.rs`/`macos.rs`/`windows.rs`/`heap.rs`, and the 5-instruction client-request `asm!`).
   - Materialize `swole_attr` into `crates/swole-macros`, leaving only `syn` parsing and `quote` token emission in `crates/swole-macros/src/lib.rs`.
4. **Verify:**
   - Run `swole sim` before and after on `crates/swole/benches/{fixture,recorded}.rs` (covering `Iterations::next`/`Drop` and `Counter::add`/`Peak::record` hot paths) and require identical instruction counts (or record any unavoidable shift explicitly in the PR body & release notes).
   - Pass `_lint-swole-dependencies`, `just doc` (`compile_fail` counter-name doc tests), all `crates/swole/benches/*` and unit tests (`iterations/test.rs`, `throughput/test.rs`, `src/test.rs`), `snek prove --check`, `snek tv`, `snek rs verify-package`, and `nix develop --command quest gate just ci`.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [runner-and-harness-hot-path-cleanup](/quest/m3/runner-and-harness-hot-path-cleanup.md) - cache-line aligns `Recorded` and cleans up `crates/swole` perf reads before porting
