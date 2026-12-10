# [S] Fold the preload's duplicated waits and locks

## Goal

The libraries swole still preloads after SwoleSim cutover (`crates/cargo-swole/{preload,trace,allocs,interpose}.rs`, for `quick`, Linux/macOS `bench` heap passes, and `swole test`) define each wait and lock once, moving only `quick`/`bench` preload and `heap_hash` series once Valgrind's `sim.so` is gone.

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#78](https://github.com/kixel-ai/swole/pull/78)): ✅ keep it rather than dropping.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ retarget from `valgrind-3-28.md` (moved to `m2`) to require [SwoleSim cutover](/quest/m1/swole-sim/cutover.md) in `m1`, so only the surviving `quick`/`bench`/`test` preload code is deduplicated without breaking Valgrind `sim` series (rejected: moving to `m2` behind `valgrind-3-28.md`; deleting).

Found by the 2026-11-29 code audit ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)); re-check each item after `swole-sim/cutover.md` deletes Valgrind-only code:

- `pthread_cond_clockwait` fits the `until!` macro as it is.
- `pthread_cond_timedwait` is `until()` apart from its versioned lookup and inferred clock.
- `syscall`'s `FUTEX_WAIT_BITSET` branch is `until(clock, at, .., set_timeout)`.
- `Shared<T>` is defined in each of `preload.rs`, `trace.rs`, and `allocs.rs`; define it once in `preload.rs`, keeping `interpose.rs`'s own copy, since it builds alone.
- The spin lock `locked()` is the same in `trace.rs` and `allocs.rs`; give it a parameter for the static it locks.
- `trace.rs`'s `null` and `null_char` are one generic function.

Prove with the tests that the waits still time out as they did, that `quick`/`bench`/`test` preload tests stay green, and that `just clippy` stays clean.

## Required

- [Switch swole sim default to SwoleSim and remove Valgrind plumbing](/quest/m1/swole-sim/cutover.md) - removes Valgrind-only `sim.so` plumbing and switches SwoleSim's allocation series and `sim_cache` `"heap"` keys off `preload::heap_hash(true)` onto SwoleSim's backend identity so deduplicating preloads moves only `quick`/`bench` series
