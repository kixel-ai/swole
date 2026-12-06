# [XS] Make --time-warp clock steps independent of scheduling perturbations

## Goal

`test_shim::tick()` (virtual clock advances) and `test_shim::perturb()` (mutex/futex scheduling yields) draw from separate atomic step counters instead of one shared global `STEP`, and the `--time-warp` repeatability test in `crates/cargo-swole/tests/test.rs` runs without libtest's concurrent main-thread clock race so `just ci` stops flaking. Non-goal: guaranteeing exact multi-threaded clock equality under arbitrary concurrent scheduling.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ fix the `test_shim.rs` shared-counter bug and test race in `m0` (rejected: loosening the test assertion without decoupling `tick()` and `perturb()`).

Culprit: [kixel-ai/swole#123](https://github.com/kixel-ai/swole/pull/123) introduced one global `static STEP: AtomicU64` in `crates/cargo-swole/test_shim.rs:44,102-121` shared by both `tick()` (`preload.rs:443`) and `perturb()` (`preload.rs:684,895` on every `pthread_mutex_lock` and `SYS_FUTEX`). Because libtest runs every test on a worker thread concurrently with its main thread, main-thread mutex/futex locks advance `STEP` non-deterministically before `random_clock()` reads `Instant::now()`.

Implementation guidance:

- Split `STEP` in `crates/cargo-swole/test_shim.rs` into separate `TICK_STEP` and `PERTURB_STEP` atomics (with distinct salt/mix values so their draw streams stay independent).
- Check whether libtest's main thread also calls `clock_gettime` concurrently with `random_clock()` in `crates/cargo-swole/tests/test.rs:692-704,878`; isolate exact `--time-warp` clock-step repeatability in a single-threaded `harness = false` test (keeping RNG replay, epoch, expired-wait, and ready-I/O checks in the libtest fixture intact).
- Verify determinism across repeated runs (including under `taskset -c 0`).

## Hosts

- linux - `test_shim.rs` preload runs on Linux

## Closes

- [#164](https://github.com/kixel-ai/swole/issues/164)
