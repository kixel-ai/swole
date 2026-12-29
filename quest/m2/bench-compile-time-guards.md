# [S] Catch unpolled futures, dual throughput, and invalid counts at compile time

## Goal

Make three silent or late-failing `#[bench]` authoring mistakes fail at compile time (or return structured harness errors instead of panicking), without shrinking ergonomics for valid benchmarks:

1. Returning a `core::future::Future` from a `#[bench]` function fails to compile with a clear diagnostic pointing to `tokio::runtime::Builder::new_current_thread()` + `block_on`, instead of silently wrapping the unpolled future in `black_box(output)` and dropping it without even a `#[must_use]` warning.
2. Declaring throughput in both `#[bench(bytes/items = ...)]` and `setup` (`with_bytes`/`with_items`) fails to compile with a clear diagnostic instead of compiling, passing `swole list`, and failing only when that case runs.
3. Literal zero or negative `#[bench(bytes = 0)]` / `#[bench(items = -1)]` fails at macro expansion time; runtime throughput validation distinguishes zero from negative/overflow instead of silently mapping both to `0`; and a by-value `setup` changing throughput between calls returns a structured harness `Err` instead of panicking with `assert_eq!`.

Non-goals: rejecting `Result` return types (valid benchmarks such as `moq-auth`'s `refuse` intentionally benchmark error paths returning `Result::Err`), rejecting `Iterator` return types (valid benchmarks may construct iterators and `crates/swole/benches/shapes.rs:36` returns `impl Iterator`), replacing `impl TryInto<u64>` with `NonZeroU64` (which would break ergonomic `bytes = 64` and `with_items(rows, rows.len())`), or bumping `SWOLE_PROTOCOL`.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ Reject `core::future::Future` benchmark return types at compile time via autoref specialization in an uncalled closure inside `#[bench]` expansion, keeping any borrowed input lifetime local to the closure so borrowing outputs (`fn f(x: &str) -> Out<'_>`) and `impl Trait + use<>` continue to compile cleanly (rejected: allowing `Future` returns with a prose warning; rejecting `Result` or `Iterator` returns, which breaks real downstream benchmarks in `moq` and `crates/swole/benches/shapes.rs`; passing the output through a generic wrapper function whose signature leaks borrowed input lifetimes).
- ✅ Reject dual throughput (both `#[bench(bytes/items = ...)]` and `with_bytes`/`with_items` in `setup`) at compile time via a specialized `PlainSetup` trait when `options.throughput.is_some()`, deleting the unreachable runtime dual-throughput branch in `Prepared::build_with_size` (rejected: keeping the late runtime error).
- ✅ Keep `impl TryInto<u64>` on `bytes`/`items`/`with_bytes`/`with_items`, reject literal `0` and unary `-` integer literals in `swole-macros`, preserve the error cause (`Zero` vs `OutOfRange`) in `Throughput`, and return a structured `Err(String)` when a by-value `Setup::fresh` changes throughput across calls instead of panicking with `assert_eq!` (rejected: requiring `NonZeroU64`, which degrades ergonomics for `len()` and integer literals).
- ✅ Mark the implementation PR title as breaking (`feat(swole)!: ...`) because previously-compiling invalid benchmarks now fail to compile, and verify downstream consumers (`moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, `moq-dev/moq.pro`) compile cleanly (rejected: deprecation shims or opt-out flags, per `AGENTS.md`).

Why this matters:

- `crates/swole-macros/src/lib.rs:267` and `crates/swole/src/lib.rs:902,1302,1317,1366` pass every benchmark's return value to `black_box(output)` and drop it, suppressing Rust's `#[must_use]` lint on `Future`. Writing `#[bench] fn work() -> impl Future<Output = ()> { async { ... } }` or forgetting `.block_on(...)` compiles silently with zero warnings and benchmarks constructing an unpolled state machine.
- `crates/swole/src/lib.rs:858-873` (`Prepared::build_with_size`) only checks for dual throughput at execution time, after compilation and `swole list` have already passed.
- `crates/swole/src/throughput.rs:36-47` uses `n.try_into().unwrap_or(0)`, conflating negative/overflowing values with zero and accepting literal `#[bench(bytes = 0)]` at compile time, while `crates/swole/src/throughput.rs:123` panics with `assert_eq!` if a by-value `setup` changes throughput between calls.

Implementation steps:

1. **Compile-time `Future` return rejection (`crates/swole/src/lib.rs`, `crates/swole-macros/src/lib.rs`):**
   - In `swole::__private`, add an autoref-specialization guard:
     - `pub struct Output<T>(core::marker::PhantomData<fn() -> T>);`, `pub fn output<T>(_: T) -> Output<T>`, plus marker types `IsFuture` and `NotFuture`.
     - Two traits at different autoref depths: `pub trait CheckFuture { fn check_future(&self) -> IsFuture; }` implemented for `&Output<F>` where `F: core::future::Future` (receiver type `&&Output<F>`), and `pub trait CheckNotFuture { fn check_future(&self) -> NotFuture; }` implemented for `Output<T>` (receiver type `&Output<T>`).
     - A gate function `pub fn require_not_future<T: AllowedOutput>(_: T)` where `#[diagnostic::on_unimplemented(message = "a `#[swole::bench]` function cannot return an unpolled `Future`", note = "drive async work with `tokio::runtime::Builder::new_current_thread()` and `rt.block_on(...)`")] pub trait AllowedOutput {}` is implemented ONLY for `NotFuture` (not `IsFuture`).
     - Calling `(&&#h::output(...)).check_future()` probes `&&Output<T>` by value first (matching `CheckFuture`'s `&self` when `T: Future` and failing `AllowedOutput` with the custom diagnostic) and otherwise derefs once to `&Output<T>` (matching `CheckNotFuture`'s `&self` and succeeding). (Calling with a single `&` would match `CheckNotFuture` by value before autoreffing to `CheckFuture`, so the double `&&` is required.)
   - Emit the uncalled type-check closure inside `#[bench]`'s generated `cases` function when `!timed` (skip for `#[bench(self_timed)]`, whose signature already pins the return type to `::core::time::Duration` and adds the `Iterations` parameter), never executed at runtime:
     - 0-arg: `let _ = || { use #h::{CheckFuture as _, CheckNotFuture as _}; #h::require_not_future((&&#h::output(#pointer())).check_future()); };` (plain `let _ = || ...`, NOT `let _: fn() = || ...`, since `#pointer` is a local binding at `crates/swole-macros/src/lib.rs:424`).
     - 1-arg: `let _ = |#input: #ty| { use #h::{CheckFuture as _, CheckNotFuture as _}; #h::require_not_future((&&#h::output(#pointer(#input))).check_future()); };`
     - Verify with compile tests that `fn f() -> impl Future<Output = ()>`, `fn f() -> std::future::Ready<()>`, and `fn f(s: &str) -> Pin<Box<dyn Future<Output = usize> + '_>>` all fail to compile with the diagnostic, while `fn f() -> Result<(), ()>`, `fn f(s: &str) -> &str`, `fn f(s: &[u8]) -> impl Iterator<Item = u8> + use<>`, and `#[bench(self_timed)]` returning `Duration` all compile cleanly.
2. **Compile-time dual-throughput rejection (`crates/swole/src/throughput.rs`, `crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`):**
   - Keep `let setup = #h::setup::<#ty, _>(#make).infer();` FIRST on the borrowed and by-value setup branches so unconstrained setups like `setup = Default::default` pin their return type to `#ty` before any throughput probe runs, and bind `let setup = #h::setup::<(), _>(move || #made);` on the `options.each.is_some()` branch (`crates/swole-macros/src/lib.rs:281-283`, which skips `.infer()`).
   - When `options.throughput.is_some()` in `crates/swole-macros/src/lib.rs`, emit `#h::require_plain_setup((&&setup).check_no_throughput());` on the `setup` binding across ALL THREE branches (`each`, borrowed `kept`, and by-value `fresh`) before calling `setup.kept()` / `setup.fresh()`:
     - `pub trait CheckHasThroughput { fn check_no_throughput(&self) -> HasThroughput; }` implemented for `&Setup<I, F>` where `F: FnOnce() -> WithThroughput<T>` (receiver `&&Setup<I, F>`).
     - `pub trait CheckPlainSetup { fn check_no_throughput(&self) -> PlainSetup; }` implemented for `Setup<I, F>` where `F: FnOnce() -> T` (receiver `&Setup<I, F>`).
     - `#[diagnostic::on_unimplemented(message = "throughput is already declared on `#[bench]`", note = "remove `with_bytes`/`with_items` from `setup` or remove `bytes`/`items` from `#[bench]`")] pub trait NoDualThroughput {}` implemented ONLY for `PlainSetup`.
   - Remove the now-unreachable dual-throughput runtime error check from `Prepared::build_with_size` (`crates/swole/src/lib.rs:863-865`) and update tests in `crates/swole/src/throughput/test.rs` and `crates/cargo-swole/tests/integration/run/throughput.rs` (moving the dual-throughput test from a runtime failure to a `compile_fail` test).
3. **Compile-time & structured throughput count validation (`crates/swole-macros/src/lib.rs`, `crates/swole/src/throughput.rs`, `crates/swole/src/lib.rs`):**
   - In `crates/swole-macros/src/lib.rs`, inspect literal `bytes = ...` / `items = ...` expressions: reject integer literal `0` and negated literals (`-1`, etc.) with a `syn::Error` at the expression's span.
   - In `crates/swole/src/throughput.rs:30-48`, represent invalid runtime counts cleanly (e.g. distinguish `Zero` vs `OutOfRange` via an internal enum or `Result<Throughput, ThroughputError>`) so negative/overflowing runtime values report `"throughput must be a positive integer (got negative or out-of-range value)"` rather than `"throughput must be positive, got 0"`.
   - In `crates/swole/src/throughput.rs:114-127`, replace `assert_eq!(next.throughput, throughput, ...)` in `Setup::fresh` with a fallible generator (`impl FnMut() -> Result<T, String>`) plumbed through `Sampler::count` / `Sampler::time` (`crates/swole/src/lib.rs`) so a changing throughput returns a structured harness error (`Err(...)`) instead of aborting with a panic backtrace.
4. **Verification:**
   - Add `compile_fail` doctests / UI tests covering: returning `impl Future`, `Ready<u64>`, borrowing `Pin<Box<dyn Future + '_>>`, dual throughput (`#[bench(bytes = 8, setup = || with_bytes(0u64, 8))]` for borrowed, by-value, and `each` setups), literal `#[bench(bytes = 0)]`, and literal `#[bench(items = -1)]`.
   - Add unit/integration tests covering valid borrowing returns, `Result`, `impl Iterator + use<>`, unconstrained inferred setups with attribute throughput (`#[bench(setup = Default::default, items = 2)] fn inferred(n: usize)`, matching `crates/cargo-swole/tests/integration/run/throughput.rs:79`), `#[bench(self_timed)]`, runtime `with_bytes(x, 0)` vs `with_bytes(x, -1i32)` distinct error messages, and structured error (no panic) when by-value `setup` changes throughput on the second call.
   - Update `crates/swole/README.md` and `docs/reference.md` where dual-throughput or throughput validation errors are documented.
   - Run `just ci` in `nix develop`.

## Related

- [Split swole::Peak from Counter and enforce suite-wide counter consistency](/quest/m2/peak-type-and-counter-consistency.md) - sibling `crates/swole` API anti-misuse cleanup
- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-announcement breaking change
