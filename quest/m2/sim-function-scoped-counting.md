# [M] Scope SwoleSim counting to the benchmark function and reject empty bodies

## Goal

`swole sim` scopes SwoleSim instruction/cache/heap counting strictly to the benchmark function's entry and return via a new `SWOLE_BENCH_FN` client request (eliminating the ~20–30 harness trampoline instructions currently included in every count) and fails loud when a benchmark executes no real body work (such as an empty or fully DCE'd `ret`-only function), instead of silently reporting trampoline instructions as an exact count.

Non-goals: breaking `--program` external benchmarks that use standard Callgrind `START_INSTRUMENTATION`/`STOP_INSTRUMENTATION` directly (they keep working via the existing `CT+4`/`CT+5` path); changing native `bench` timing windows.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ add `SWOLE_BENCH_FN` (`0x5357_0005`) so SwoleSim starts/stops counting on entry/return of the benchmark function address itself (0 trampoline instructions in `sim` counts, bumping `SWOLE_PROTOCOL`), reject empty/`ret`-only benchmark bodies as "measured nothing", and gate [announce-swole](/quest/m2/announce-swole.md) on this breaking protocol/count-shift change (rejected: keeping the trampoline window and only inspecting `dump.functions`; dropping).

Implementation guidance:

- **Harness & macro (`crates/swole-macros/src/lib.rs`, `crates/swole/src/lib.rs`, `crates/cargo-swole/src/swolesim/mod.rs`):**
  - Raise `SWOLE_PROTOCOL` (and matching runner constant) by one unless it was already raised since the last published `swole-v*` release (per `docs/reference.md`, multiple breaking wire edits between two published releases share a single protocol bump, while any breaking wire change after a release must bump again), AND bump SwoleSim's `BACKEND` version constant (`crates/cargo-swole/src/swolesim/mod.rs:28`, e.g. `SwoleSim v4` → `SwoleSim v5`) so the `sim` fingerprint changes (`crates/cargo-swole/src/fingerprint.rs:10,25-27`) and pre-/post-trampoline counts never merge into the same `metrics.json` series. Use a `feat!:` conventional PR title.
  - Add client request `SWOLE_BENCH_FN: usize = 0x5357_0005` in `crates/swole/src/lib.rs`'s `valgrind` module.
  - Pass the benchmark function's raw entry address (`ident as *const () as usize` — the same pointer `black_box(ident as fn(...) -> _)` calls indirectly) to `Meter::start_fn(fn_addr)` / `SWOLE_BENCH_FN` right before invoking the benchmark in `Fresh::count`, `Kept::count`, `FreshTimed::count`, and `KeptTimed::count` (leaving native `SWOLE_HEAP=1` and `recorded::open()`/`close()` bracketing intact).
- **SwoleSim (`crates/cargo-swole/src/swolesim/dispatch.rs`, `sim.rs`, `mod.rs`):**
  - Handle `0x5357_0005` in `dispatch::client`: arm a pending entry trigger for `target_fn_addr = args[1]`.
  - When execution enters `target_fn_addr` (at call depth 0), drain/zero, start heap + `d.mode = 1`, record return depth/return address, and when that outermost invocation returns, drain, stop heap + `d.mode = 0` (handling recursive benchmark functions correctly via call-depth tracking so inner returns do not prematurely stop counting!).
  - Keep `CT+4` (`START_INSTRUMENTATION`) and `CT+5` (`STOP_INSTRUMENTATION`) working unchanged for `--program` external workloads that do not send `SWOLE_BENCH_FN`.
  - In `crates/cargo-swole/src/swolesim/mod.rs` (where `dump.costs[0] == 0` is currently checked): also track whether the benchmark body executed any work beyond a trivial empty `ret` (e.g. `dump.costs[0] <= 1` or only a bare `ret`/empty prologue/epilogue with no body instructions, verified against compiled `#[bench] fn empty() {}` and a DCE'd pure computation returning `()` in release mode), and fail loud naming the benchmark (`SwoleSim measured no work for ...: body is empty or optimized away`).
  - Also verify what happens under `swole bench` for an empty/DCE'd function if feasible (or document why `sim` is the structural DCE detector while `bench` still guards `MAX_ITERATIONS`).
- **Docs & tests:**
  - Update `docs/reference.md` (SwoleSim counting boundary, empty/DCE'd failure contract, `SWOLE_PROTOCOL`).
  - Add integration tests per `AGENTS.md` ("Each error that fails a run for an untrusted measurement has a test that triggers it"):
    1. `#[bench] fn empty() {}` fails loud in `swole sim`.
    2. A DCE'd computation returning `()` (without `black_box`) fails loud in `swole sim`.
    3. A recursive `#[bench]` function counts all recursive frames cleanly until the outermost return.
    4. `swole sim --program ...` using Callgrind `START_INSTRUMENTATION`/`STOP_INSTRUMENTATION` continues to pass unchanged.
    5. Existing repeatability tests confirm trampoline instructions no longer appear in `dump.functions` / `inspect` output, and fingerprint tests confirm the `BACKEND` version bump changes the `sim` fingerprint label.
- Downstream context: bumping `SWOLE_PROTOCOL` requires updating `swole` + `cargo-swole` together across `moq`, `rind`, `kodecs`, `moq.pro`, and `rust2` on the next release, and causes a one-time ~20–30 instruction drop in `sim` baselines (ideal pre-announcement).

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
