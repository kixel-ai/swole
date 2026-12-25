# [M] Evaluate bytes/items lazily with constant and setup-derived support

## Goal

`#[bench]` evaluates `bytes`/`items` throughput lazily only for the selected case (never during `SWOLE_LIST=1` and never for unselected sibling cases), accepts plain integer constants for `bytes`/`items` even when `args` is set (deleting dummy `|_| CONST` closures), and lets `setup` return `swole::with_bytes(value, n)` / `swole::with_items(value, n)` when throughput depends on the built fixture so setup never runs twice and never contaminates `inputs::Trace`.

Non-goals: printing throughput in `swole list`; breaking the 400+ existing `#[bench(args = ..., setup = ..., bytes = |arg| ...)]` call sites that derive throughput from `arg`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ evaluate `bytes`/`items` lazily inside `Case::build` for the selected case only, accept constants alongside `fn(arg)` when `args` is present, add `swole::with_bytes(val, n)` / `swole::with_items(val, n)` for setup-derived throughput, and gate [announce-swole](/quest/m2/announce-swole.md) on this harness API change (rejected: breaking all existing `bytes = |arg| ...` sites to pass `&SetupOutput`; dropping).

Implementation guidance:

- **Lazy evaluation (`crates/swole/src/lib.rs`, `crates/swole-macros/src/lib.rs`):**
  - Move throughput computation out of `__private::each` / `cases()` and into `Case::build` (so `Case` no longer computes `Throughput` during `SWOLE_LIST=1` or for unselected sibling args when `SWOLE_BENCH=<one_case>` is set!).
  - Have `Case::build` return `(Option<Throughput>, Box<dyn Sampler>)` (or expose `Sampler::throughput(&self) -> Option<Throughput>`), validating `n > 0` right before measuring the selected case (preserving the fail-loud zero/negative throughput error for executed cases while keeping `SWOLE_LIST=1` purely side-effect-free on throughput functions).
  - Verify `SWOLE_LIST=1` still prints only protocol + names, and running one case never invokes throughput functions for sibling cases (preventing sibling file/env reads from polluting `inputs::Trace`).
- **Constants with `args` (`crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`):**
  - Allow `#[bench(args = ..., bytes = CONST)]` and `#[bench(args = ..., items = CONST)]` without requiring `|_| CONST`.
  - Support both constants (`u8..u64`, `usize`, `i32..isize`, `const` expressions) and callables of `arg` (`|n| n`, `str::len`, helper functions) cleanly via macro-side autoref/helper dispatch (preserving type inference on untyped closures like `|s| s.len()` as `__private::amount` currently does).
- **Setup-derived throughput (`crates/swole/src/lib.rs`, `crates/swole-macros/src/lib.rs`):**
  - Export `swole::WithThroughput<T>` (or opaque wrapper) constructed by `swole::with_bytes(value, n)` and `swole::with_items(value, n)` (where `n: impl TryInto<u64>`).
  - Through a small private `IntoInput` trait implemented for both bare `T` (`throughput = None`) and `WithThroughput<T>` (`throughput = Some(...)`), let any `setup` function return either `T` or `WithThroughput<T>` transparently while the `#[bench]` function still receives `&T`, `&mut T`, or `T` (and `before`/`after`/`each` still receive `&mut T`)!
  - Fail loud at runtime (or compile time if detectable) if a benchmark declares both attribute-level `bytes`/`items` AND a `setup` returning `with_bytes`/`with_items` (preventing ambiguous duplicate throughput declarations), and fail loud if `n == 0` or negative.
  - Keep `crates/swole` dependency-free and small; zero `SWOLE_PROTOCOL` wire change is needed since `swole throughput <unit> <n> <name>` stays identical.
- **Docs & tests:**
  - Update `crates/swole/README.md` and `docs/reference.md`.
  - Add unit and integration tests proving:
    1. `SWOLE_LIST=1` does not execute `bytes`/`items` closures.
    2. Running `SWOLE_BENCH=foo[a]` does not execute `bytes`/`items` for `foo[b]` (and `sim` `inputs` trace does not contain files touched by `b`'s throughput closure).
    3. `#[bench(args = [1, 2], bytes = 64)]` compiles and reports 64 bytes/call.
    4. `setup` returning `swole::with_items(fixture, count)` passes `&Fixture` / `&mut Fixture` / `Fixture` to the bench, works in `sim` and `bench`, fails on `count == 0`, and fails if combined with attribute `bytes`/`items`.
- Downstream context: once released, `kodecs` (`kodecs-h264-reference/benches/encode.rs`) can delete `fn frames(case)` and stop double-loading raw video fixtures, and `moq`/`moq.pro`/`kodecs`/`rattle2` can delete ~40+ dummy `|_| CONST` closures.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md) - shares `#[bench]` macro expansion in `crates/swole-macros/src/lib.rs`
