# [L] Add per-call each handoff and verify/label self-timed benchmarks

## Goal

`#[bench]` supports a per-call `each = prepare` step that hands a fresh or setup-borrowing value into the benchmark with both `prepare` and drop outside measurement (working across `sim`, `bench`, and `inspect --native`), and replaces fragile syntactic `"Iterations"`/`"Duration"` macro matching with explicit `#[bench(self_timed)]` and verified full-consumption `Iterations` (keeping single-threaded `self_timed` `sim` counts deterministic and exact with their existing whole-call scope label).

Non-goals: adding inline mid-call `swole::untimed` regions (rejected twice in [kixel-ai/swole#97](https://github.com/kixel-ai/swole/issues/97)); excluding `self_timed` benchmarks from `sim` or relabeling single-threaded deterministic `self_timed` counts as `~` sampled (since `moq` relies on exact `sim <base>` regression verdicts on single-threaded `kuic` benches).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ add `each = prepare` per-call state handoff (borrowing `&mut Setup` via monomorphized `Sampler`), replace syntactic `"Iterations"`/`"Duration"` detection with explicit `#[bench(self_timed)]` plus verified `Iterations` consumption, keep single-threaded `self_timed` counts exact in `sim` with their whole-call scope label (`self_timed: true`), and gate [announce-swole](/quest/m2/announce-swole.md) on this breaking harness API change (rejected: callback-only `swole::Batch`; excluding self-timed benches from `sim`; relabeling deterministic single-threaded self-timed counts as `~` sampled, which strips `moq`'s `kuic` of exact compare verdicts).

Implementation guidance:

- **Per-call `each = prepare` handoff (`crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`):**
  - Add `each = <path>` to `#[bench(...)]` (requires `setup = ...`; mutually exclusive with `before`, `after`, and `self_timed`).
  - Generate a monomorphized local `Sampler` struct inside the macro expansion (no `Box<dyn FnMut>` boxing of `each`), so `fn prepare(s: &mut Setup) -> Step<'_>` (or `&Setup` -> `Step<'_>`) can return a value that borrows from `self.input` (e.g. `(Group<'_>, &[Bytes])` in `moq-json/benches/window.rs`)!
  - In the generated `Sampler`:
    - `count(&mut self, meter)`: `let mut step = prepare(&mut self.input); meter.start(); let out = black_box(call(&mut step)); meter.stop(); drop(out); drop(step);` (supporting `&Step`, `&mut Step`, or by-value `Step` matching the benchmark parameter's mode, with borrow-outside-clock for `&`/`&mut`).
    - `time(&mut self, iterations)`: per-call timing (`Window::Call(CallReasons::EACH)` or `CallReasons::BEFORE`) with `prepare` before `clock::<PROFILED>()` and `drop(out); drop(step);` after `since::<PROFILED>(start)`, so `sim`, `bench`, AND `inspect --native` all measure only the benchmark body!
  - Ensure `pointer` coercion supports HRTB references (e.g. `fn(&mut Group<'_>) -> _`) cleanly.
- **Explicit `#[bench(self_timed)]` and verified `Iterations` (`crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`):**
  - Remove syntactic ident matching (`last.ident == "Iterations"` / `last.ident == "Duration"`) in `crates/swole-macros/src/lib.rs`.
  - Add `#[bench(self_timed)]` (combinable with `args`, `setup`, `bytes`, `items`; mutually exclusive with `before`, `after`, `each`). Let Rust's type checker enforce `::swole::Iterations` and `::core::time::Duration` directly in the generated trampoline (`fn(..., ::swole::Iterations) -> ::core::time::Duration`), making type aliases and unrelated `struct Iterations` safe.
  - Make `Iterations` verify that the benchmark actually ran the requested count:
    - Track consumed iterations inside `Iterations` (e.g. backed by an internal `AtomicU64` / token checked after the call returns) so `for _ in iterations` increments consumption and dropping the iterator early fails loud (`expected N iterations, ran M`).
    - Provide an explicit thread-safe splitting/claiming method for worker-pool benchmarks (such as `rind/rustls.rs`'s `pool.run(iterations)` and `rattle2`'s barrier loops, e.g. `iterations.split(workers)` or `iterations.take(n)` / `let guard = iterations.remaining()`) so multi-threaded benches can distribute work across threads while still accounting for the exact total `N` (removing raw unchecked `.get()` or requiring explicit accounting).
    - Refuse `Duration::ZERO` (already guarded in `bench`) and fail loud if consumed count != requested count in both `sim` (`iterations = 1`) and `bench`.
- **Keep `self_timed` scope labeling exact when single-threaded (`crates/cargo-swole/src/lib.rs`, `compare.rs`, `metrics.rs`):**
  - Keep single-threaded `self_timed` `sim` counts exact (deterministic under SwoleSim, preserving exact `sim <base>` verdicts for `moq`'s `kuic` benches), while continuing to label their wider scope via `self_timed: true` in JSON and the whole-call scope note in Markdown (marking `~` only when `threaded`, matching `AGENTS.md`).
  - Check whether adding a new `CallReasons` token (`each`) requires raising `SWOLE_PROTOCOL` (raise it by one unless it was already raised since the last published `swole-v*` release, sharing at most one bump between published releases per `docs/reference.md`); use a `feat!:` conventional PR title for the breaking `#[bench(self_timed)]` / `Iterations` API change.
- **Docs & tests:**
  - Update `crates/swole/README.md`, `docs/reference.md`, and `docs/agent-workflow.md`.
  - Add unit and integration tests covering:
    1. `each = prepare` returning a value borrowing `&mut Setup`, verified in `sim`, `bench`, and `inspect` (excluding `prepare` and `drop` from counts and wall time).
    2. `#[bench(self_timed)]` working with type-aliased `Iterations`/`Duration` and rejecting unrelated `struct Iterations` on normal benches.
    3. Unconsumed/short `Iterations` loop failing loud in both `sim` and `bench`, and thread-pool split/claim passing when summing to `N` and failing otherwise.
    4. Single-threaded `self_timed` `sim` benchmarks keeping exact compare verdicts alongside `self_timed: true` scope labeling.
- Downstream context: once released, convert `moq/rs/moq-json/benches/window.rs` (`push`) to `each`, add `self_timed` + updated `Iterations` to the ~14 remaining self-timed call sites across `moq` (`kuic`, `kuic-sock`, `kio`, `moq-uring`, `moq-relay`), `moq.pro` (`edge/benches/wall.rs` — also fixing its quantile-return misuse), `rind` (`rustls.rs`), and `rattle2` (`threads.rs`).

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [lazy-throughput-setup](/quest/m2/lazy-throughput-setup.md) - shares `#[bench]` macro expansion in `crates/swole-macros/src/lib.rs`
