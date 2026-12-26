# [S] Eliminate Fresh::timed Vec allocation and DRAM streaming for Copy args

## Goal

Bare `#[bench]` functions and `#[bench(args = [...])]` functions with `Copy` inputs run under `Window::Sample` with zero per-sample heap allocation or input-buffer DRAM streaming inside the timed/PMU loop, eliminating the harness `Vec<I>` allocation/drop noise that currently pollutes timings, `CPUs busy`, `minor faults`, `kernel time share`, and `max RSS`.

Non-goals: changing `Window::Call` semantics for `setup` or `Drop` inputs/outputs; introducing per-benchmark configuration knobs; changing `serve()`'s `rusage`/`WALL` bracketing (once `Vec<I>` is removed, no `Window::Sample` sampler does work outside its timed loop); breaking `#[bench(self_timed)]` or `each = prepare` from [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md).

## Plan

- **Root cause verified in source:**
  - `crates/swole/src/lib.rs:1309-1324` (`Fresh::timed`): when `self.window() == Window::Sample` (no `setup`, `!needs_drop::<I>()`, `!needs_drop::<O>()`), every sample allocates `let mut inputs: Vec<I> = (0..iterations).map(|_| (self.make)()).collect()`, streams it through L3/DRAM via `for input in inputs.drain(..) { black_box((self.call)(input)); }` **inside `clock::<PROFILED>()..since::<PROFILED>(start)`**, and calls `drop(inputs)` after `since()`.
  - Because `#[bench(args = [...])]` without `setup` routes all `!needs_drop::<I>()` inputs (including `u64`, `usize`, `&str`, `&[u8]`, `[u8; N]`) through `Fresh` (`crates/swole-macros/src/lib.rs:212-225`), a 1M-iteration sample of `u64` allocates and streams 8 MiB per sample (16 MiB for `&str`; gigabytes / OOM for large `Copy` arrays), injecting cache misses, TLB misses, and memory bandwidth into timed samples, `SWOLE_COUNTERS` PMU counts, and `inspect --native` profiles. Even bare no-argument `#[bench] fn f() -> u64` routes through `Fresh` (`cloned(|| (), ...)` + `Vec<()>::drain(..)`).
  - Because `serve()` (`crates/swole/src/lib.rs:738-755`) wraps `Instant::now()` and `rusage::Usage::now()` around `time_sample(sampler.as_mut(), iterations)`, `Vec<I>`'s `mmap` + zero-page faults (`collect()`) and `munmap` (`drop(inputs)`) also inflate `minor faults`, `kernel time share`, `max RSS`, and `WALL`. Removing `Vec<I>` eliminates that leakage without touching `serve()` or bloating `Sampler::time`.
- **Harness, macro & runner changes (`crates/swole/src/lib.rs`, `crates/swole-macros/src/lib.rs`, `crates/cargo-swole/src/bench.rs`):**
  - Raise `SWOLE_PROTOCOL` (and the matching runner constant) by one unless it was already raised since the last published `swole-v*` release (per `docs/reference.md`, pending breaking wire edits between two releases share one bump), and use a `feat!:` conventional PR title since `input_clone` adds a new wire `CallReason`.
  - Add a dedicated zero-input sampler (`Plain<F>`) for no-argument `#[bench]` functions so `Window::Sample` runs `for _ in 0..iterations { black_box((self.call)()); }` with zero `Vec<()>` construction or `drain(..)`.
  - Add a `Copy`-input sampler (`Copied<I: Copy, F>`) for `#[bench(args = [...])]` without `setup` using stable-Rust autoref dispatch in `swole::__private` (keeping the harness small and zero-config, without adding trait bounds on user functions). Store one `I: Copy` value and pass `black_box(self.input)` into `self.call` each iteration (the macro's `#call` already wraps the function pointer in `black_box`).
  - Route rare `!Copy + !Drop` `args` (e.g., a `Clone + !Copy` wrapper struct with no `Drop` glue) to `Window::Call` with an explicit `CallReason::InputClone` (`input_clone`) in both `crates/swole/src/lib.rs` and `crates/cargo-swole/src/bench.rs` instead of allocating `Vec<I>`, so no `args` benchmark can ever allocate `iterations * size_of::<I>()` bytes.
- **Verification:**
  - Unit and integration tests confirming:
    1. A `Copy`-arg `#[bench(args = [...])]` (`u64` and `[u8; 256]`) running `100_000` iterations under `bench` / `Window::Sample` triggers zero harness heap allocations (`minor faults` and RSS do not scale with `iterations`) and keeps `CPUs busy` near 1.0.
    2. `black_box(self.input)` prevents LLVM from hoisting or constant-folding a pure `Copy`-arg benchmark across iterations.
    3. A `!Copy + !Drop` `Clone`-only `args` benchmark compiles and runs via `Window::Call` (`input_clone`) without unbounded memory growth.
    4. Bare no-argument `#[bench]` runs via `Plain` with unchanged `sim` and `bench` contracts.
  - Update `docs/reference.md` where `Window::Sample` input handling and `CallReason` are documented.

## Related

- [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md) - touches `crates/swole/src/lib.rs` and `crates/swole-macros/src/lib.rs` (`Fresh`/`Kept` samplers)
- [sim-function-scoped-counting](https://github.com/kixel-ai/swole/pull/467) - shares the next `SWOLE_PROTOCOL` bump and touches sampler `count()` paths
