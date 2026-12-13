# [S] Fold the preload's duplicated waits and locks

## Goal

The libraries swole still preloads now that SwoleSim alone counts `sim` (`crates/cargo-swole/{preload,allocs,interpose}.rs`, for Linux/macOS `bench` heap passes and the temporary `swole test` bridge) define each wait and lock once, moving only `bench` `heap_hash` series.

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#78](https://github.com/kixel-ai/swole/pull/78)): ✅ keep it rather than dropping.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ retarget from `valgrind-3-28.md` (moved to `m2`) to require SwoleSim cutover in `m1`, so only the surviving `bench`/`test` preload code is deduplicated without breaking Valgrind `sim` series (rejected: moving to `m2` behind `valgrind-3-28.md`; deleting).

Found by the 2026-11-29 code audit ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)); re-check each item now that SwoleSim cutover ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)) deleted Valgrind-only code:

- `pthread_cond_clockwait` fits the `until!` macro as it is.
- `pthread_cond_timedwait` is `until()` apart from its versioned lookup and inferred clock.
- `syscall`'s `FUTEX_WAIT_BITSET` branch is `until(clock, at, .., set_timeout)`.
- `Shared<T>` is defined in `preload.rs` and `allocs.rs`; define it once in `preload.rs`, keeping `interpose.rs`'s own copy, since it builds alone.
- Deduplicate any remaining spin locks and helpers shared across surviving preload sources (Valgrind's `trace.rs` and `emulate.rs` went with SwoleSim cutover).

Prove with the tests that `bench`/`test` preload tests stay green and that `just clippy` stays clean.
