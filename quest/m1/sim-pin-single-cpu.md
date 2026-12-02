# [S] Pin sim processes to one allowed CPU

## Goal

`swole sim` pins counted benchmark processes (both the Valgrind pass and `sim`'s native allocation pass) to a single allowed CPU so `std::thread::available_parallelism()` deterministically observes `1` across hosts, CPU affinities, and cgroup quotas, and versions the `sim` fingerprint so pre-pinning and post-pinning counts never share a series while cross-host series and caches stay unified.

Non-goal: putting transient cgroup scope paths or physical CPU IDs into the `sim` series, or changing CPU availability for `quick` or `bench`.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#139](https://github.com/kixel-ai/swole/issues/139)):

- ✅ Pin `swole sim` benchmark processes to 1 allowed CPU via `sched_setaffinity` before launching Valgrind, making `available_parallelism()` deterministically `1` across every host and cgroup quota without splitting cross-host `sim` series or `mbx-cache` (rejected: recording effective CPU count as a per-benchmark series input when probed; adding effective CPU count to the global `sim` fingerprint). Valgrind already serializes guest execution onto one host thread, and multi-core scaling belongs in `bench`.

Implementation guidance:

- Before launching a `sim` job under Valgrind (`crates/cargo-swole/src/lib.rs`) and its padded native allocation pass (`crates/cargo-swole/src/heap.rs`), pin the child's affinity to one CPU from the current allowed set (reusing the existing `perf::pin_command` / `perf::allowed` helpers, without assuming CPU 0 is allowed). Verify that the pinned child actually observes `available_parallelism() == 1` in both `sim` passes (for example on Linux kernels with >1,024-bit affinity masks where Rust's fixed-size `sched_getaffinity` query can fail and fall back to online CPUs) and fail closed if either pass observes more than 1 CPU.
- Normalize `/proc/self/cgroup` (and `/proc/thread-self/cgroup` / cgroup quota probe reads) in both `sim` passes (for example by serving a fixed-length synthetic cgroup entry from the `sim` preload so Rust's `available_parallelism()` always allocates the same path length regardless of host scope name), or fail closed whenever an unnormalized cgroup read occurs so differing cgroup path lengths can never silently shift heap layout under one exact fingerprint.
- Add a constant CPU-pinning marker (identical on every host) to `Fingerprint` (`crates/cargo-swole/src/fingerprint.rs`) so benchmarks whose setup sizes work by `available_parallelism()` start a new `sim` series instead of comparing pre-pinning multi-CPU counts against post-pinning 1-CPU counts.
- Update `worker()` in `crates/swole/benches/fixture.rs` to drop its `assert!(cpus.get() > 1, ...)` check so unfiltered `sim` runs of the shared fixture do not panic during setup, while keeping the worker thread and its coverage intact.
- Update `crates/cargo-swole/src/reuse.rs` for `Mode::Sim`: key reuse on the verified pinned value (`1`) rather than the parent runner's unpinned `CPUs` count (`reuse.rs:301-305`), and keep cgroup membership validation in reuse (rather than exempting recognized Rust probes and replaying quotas across arbitrary scope names) unless both `sim` passes normalize those probe inputs.
- Keep `inputs::launch_path` skipping `/sys/fs/cgroup` so renamed cgroup scopes with the same effective count share a series once the probe inputs are normalized.
- Verify with an address-sensitive fixture whose setup calls `std::thread::available_parallelism().unwrap().get()` (sizing both measured work and a setup allocation from it): both `--no-cache` and cached `swole sim` runs with inherited multi-CPU affinity, under `taskset -c <single-cpu>`, and across sibling cgroup scopes of different path lengths and CPU quotas produce bit-for-bit identical instruction counts, `setup_bytes`, and series fingerprints (or fail closed if exactness cannot be established).

## Hosts

- linux - exercises Valgrind `sim`, `sched_setaffinity`, and cgroup scopes

## Closes

- [#139](https://github.com/kixel-ai/swole/issues/139)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - benefits from unified cross-host `sim` series across differing core counts
