# [M] Support borrowed returns, inline closures, and &mut args diagnostics in #[bench]

## Goal

External Rust developers can write idiomatic zero-copy `#[bench(setup = ...)]` functions whose return value borrows from the setup input (such as `fn parse(input: &str) -> &str` or `fn split(buf: &[u8]) -> Vec<&[u8]>`), pass inline closures to `setup`, `before`, and `after`, and get a direct compile-time error when passing `&mut T` with `args`-without-`setup`.

Non-goals: adding `each = prepare` or `#[bench(self_timed)]` (owned by [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md)); changing wire protocol or `swole`'s runtime dependency footprint; rewriting unrelated runtime error copy.

## Plan

Decided 2026-12-26 (maintainer): ✅ keep `Kept` and its timing/counting loops inside `crates/swole` while loosening its call interface so borrowed returns work without `'static` HRTB errors, parse `setup`/`before`/`after` as `syn::Expr` routed through typed closure helpers (matching `__private::amount`), and reject `&mut T` with `args`-without-`setup` cleanly at compile time (rejected: duplicating timing loops into every macro expansion, forcing users to wrap borrowed outputs in `usize`/`.len()` workarounds, or rejecting inline closures).

Implementation guidance:

- **Borrowed return types from `&setup` / `&mut setup` (`crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`):**
  - Today `swole::__private::kept<I: 'static, O: 'static>(..., call: impl FnMut(&mut I) -> O + 'static)` and `pointer` (`#ident as #abi fn(#(#types),*) -> _`) reject any benchmark returning a reference or struct borrowing from `&setup` / `&mut setup` (such as `fn parse(input: &str) -> &str` or `fn split(buf: &[u8]) -> Vec<&[u8]>`).
  - Keep `Kept` and all `Sampler` / `Meter` / timing loops inside `crates/swole/src/lib.rs` (no timing logic duplicated into macro expansions). Loosen `Kept` so the call closure can bind `let output = black_box(#call);` and drop `output` after the measurement stops without returning `O: 'static` across the closure boundary (for example, passing an inlineable zero-overhead stop token into the call for `count()` and per-call `timed()`, and discarding the non-`Drop` output in the `Window::Sample` loop).
  - Compute `OUTPUT_DROP` at compile time without requiring `O: 'static` from the benchmark's declared return type or a non-executing, typed trampoline. Keep the trampoline's input mode aligned with the benchmark (`&I` for a shared borrow and `&mut I` for a mutable borrow), since a generic `FnOnce(&mut I) -> O` helper cannot accept a function taking `&str` or another shared borrow through coercion. This still supports deref coercions (`&String -> &str`, `&Vec<u8> -> &[u8]`) and custom ABIs, and evaluates `core::mem::needs_drop::<O>()` for any concrete lifetime (so `fn(&str) -> &str` stays `Window::Sample` while `fn(&[u8]) -> Vec<&[u8]>` stays `Window::Call(output_drop)` with `drop(output)` outside measurement).
  - Preserve the exact non-inlining `black_box` function-pointer optimization barrier without `_` return inference breaking elided input-to-output lifetimes (using the benchmark's declared return signature or a local `#[inline(never)]` trampoline bound to `#ident`).
- **Inline closures in `setup`, `before`, and `after` (`crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`):**
  - Change `Options::{setup, before, after}` from `Option<Path>` to `Option<Expr>` (matching `args`, `bytes`, and `items`).
  - Pass closures through typed private helpers whose signatures bind the parameter type (`impl FnOnce(A) -> I` for `setup` with `args`, `impl FnMut(&I)` / `impl FnMut(&mut I)` for `before` and `after`), matching how `__private::amount` already handles untyped closures for `bytes`/`items` without triggering E0282 (`(|b| b.clear())(input)` fails type inference in rustc), while keeping path calls (`Vec::clear`, `str::len`) coercing cleanly.
- **Clear compile-time error for `args` without `setup` on `&mut T` (`crates/swole-macros/src/lib.rs`):**
  - When `options.args.is_some()` and `options.setup.is_none()`, emit a clear spanned compile error if the benchmark parameter is `&mut T` (explaining that `args` without `setup` clones each argument by value; take `T` by value or add `setup = ...` to borrow `&mut` across calls), while continuing to allow `&'static` reference arguments such as `args = ["a", "b"]` with `fn f(s: &str)`.
- **Docs & tests (`crates/swole/README.md`, `docs/reference.md`, `crates/swole/benches/`, `tests/integration/run.rs`):**
  - Document inline closures in `setup`/`before`/`after` and borrowed return types from `&setup`.
  - Add tests covering:
    1. `#[bench(setup = ...)] fn(&str) -> &str` (compiling and using `Window::Sample`) and `fn(&[u8]) -> Vec<&[u8]>` (compiling and using `Window::Call(output_drop)` with drop excluded from counts/timing).
    2. Inline closures in `setup`, `before`, and `after` (both with and without `args`).
    3. Compile-error test for `args` without `setup` taking `&mut T`.

## Related

- [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md) - also updates `#[bench]` expansion in `crates/swole-macros/src/lib.rs` and `crates/swole/src/lib.rs`
