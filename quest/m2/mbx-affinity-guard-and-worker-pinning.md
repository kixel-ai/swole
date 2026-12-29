# [S] Guard mbx scheduling under narrowed CPU affinity and clean up SwoleSim worker pinning

## Goal

Production `swole sim`, `swole inspect`, and `swole test` runs invoked with a narrowed Linux CPU affinity mask (such as `taskset -c 0 swole sim`) never invoke `mbx reserve` and never trigger the shared-host `mbx` scheduler stall from [#546](https://github.com/kixel-ai/swole/issues/546), while SwoleSim worker spawning drops the unused trampoline argument, avoids redundant worker re-pinning, and keeps hybrid-CPU pinning consistent with the probed fingerprint.

Non-goals: modifying `mbx` itself (track any upstream `mbx` scheduler fix outside `swole`), reverting [#536](https://github.com/kixel-ai/swole/pull/536) or [#544](https://github.com/kixel-ai/swole/pull/544), or changing `sim` counts or fingerprints.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` after 24h PR audit): ✅ plan this `[S]` quest in `m2` (unblocked from [announce-swole](/quest/m2/announce-swole.md)) to fix the production root cause of [#546](https://github.com/kixel-ai/swole/issues/546) left open by test-only [#547](https://github.com/kixel-ai/swole/pull/547) and clean up [#536](https://github.com/kixel-ai/swole/pull/536)'s worker launch (rejected: leaving `#547` test-only; reverting `#536`).

1. **Bypass `mbx` scheduling when process CPU affinity is narrowed (`crates/cargo-swole/src/mbx.rs`):**
   - On Linux, compare `perf::allowed()` against the host's online CPU list (`/sys/devices/system/cpu/online` parsed with `perf::cpus`). When the allowed CPU set is strictly narrower than the online CPU set, treat the host `mbx` scheduler as bypassed in `mbx::scheduler()` (matching `MBX_SCHED_DISABLE`) so `mbx reserve --cpus 1` never shrinks the host scheduler's shared capacity pool (`global_capacity=1`).
   - Refactor `scheduler_with` so the narrowed-affinity condition is directly unit-tested without needing a live `mbx` daemon, and add an integration test verifying that a `taskset`/affinity-pinned `swole sim` with a stub `mbx` on `PATH` and `MBX_SCHED_DISABLE` unset makes zero `mbx reserve` calls while still succeeding.
   - Update `docs/reference.md` to note that `mbx reserve` is skipped when the caller already restricts CPU affinity.
2. **Clean up SwoleSim worker trampoline and pinning (`crates/cargo-swole/src/swolesim/mod.rs`, `crates/cargo-swole/src/lib.rs`, `crates/cargo-swole/src/fingerprint.rs`):**
   - Remove the dead trailing `WORKER` argument in `worker_command` (`crates/cargo-swole/src/swolesim/mod.rs:16-31`) when wrapping with `mbx` (`["reserve", "--cpus", "1", "--", helper, GRANTED]` instead of `[..., GRANTED, WORKER]`, since `lib.rs:147-156` ignores `nth(2)` and execs `helper WORKER` directly); update `mbx_worker_reserves_one_cpu`.
   - In `swolesim::worker()` (`crates/cargo-swole/src/swolesim/mod.rs:10-14`), skip calling `perf::pin(&[cpu])` when `perf::allowed()` already has length 1 (already pinned by `pin_command` on non-`mbx` launches or inherited across a guest `execve`), avoiding redundant pinning.
   - On hybrid CPUs (where `/sys/bus/event_source/devices/cpu_core/cpus` exists and overlaps `perf::allowed()`), keep `Fingerprint::probe()` (`crates/cargo-swole/src/fingerprint.rs:89`) and SwoleSim worker CPU selection on the same CPU class (preferring the performance-core set when allowed, matching `cores::performance()`) so an `mbx`-scheduled worker cannot land on an efficiency core and fail `"SwoleSim worker's pinned CPU differs from the fingerprint"` (`crates/swolesim/src/implementation.rs:458-459`).
3. **Validate:**
   - Run `just ci` in `nix develop`.

## Related

- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - moves `GRANTED` from `swolesim` into `cargo-swole/src/swolesim/mod.rs`
- [Eliminate warm preload lock contention, fix Windows sweep race, and wire new fixture tests](/quest/m2/cache-lock-and-fixture-hygiene.md) - parallel follow-up from the 24h PR audit
