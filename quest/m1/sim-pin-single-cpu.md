# [S] Pin sim processes to one allowed CPU

## Goal

`swole sim` pins counted benchmark processes to a single allowed CPU so `std::thread::available_parallelism()` deterministically observes `1` across hosts, CPU affinities, and cgroup quotas, preventing runs with different host CPU availability from silently diverging within one exact `sim` series while keeping cross-host series and caches unified.

Non-goal: putting transient cgroup scope paths or physical CPU IDs into the `sim` series, or changing CPU availability for `quick` or `bench`.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#139](https://github.com/kixel-ai/swole/issues/139)):

- ✅ Pin `swole sim` benchmark processes to 1 allowed CPU via `sched_setaffinity` before launching Valgrind, making `available_parallelism()` deterministically `1` across every host and cgroup quota without splitting cross-host `sim` series or `mbx-cache` (rejected: recording effective CPU count as a per-benchmark series input when probed; adding effective CPU count to the global `sim` fingerprint). Valgrind already serializes guest execution onto one host thread, and multi-core scaling belongs in `bench`.

Implementation guidance:

- Before launching a `sim` job under Valgrind (`crates/cargo-swole/src/lib.rs`), pin the child's affinity to one CPU from the current allowed set (reusing the existing `perf::pin_command` / `perf::allowed` helpers, without assuming CPU 0 is allowed).
- Align `crates/cargo-swole/src/reuse.rs` with the pinned child environment so local reuse does not miss across runs whose parent runner saw different `available_parallelism()` (or cgroup quotas) when the pinned child always sees `1`, while preserving the fail-closed check if an unpinned or unexpected direct cgroup read occurs.
- Keep `inputs::launch_path` skipping `/sys/fs/cgroup` so renamed cgroup scopes with the same effective count continue to share a series.
- Verify with a fixture whose setup calls `std::thread::available_parallelism().unwrap().get()` and passes it to the measured function: running `swole sim --no-cache` with inherited multi-CPU affinity, under `taskset -c <single-cpu>`, and under different cgroup CPU quotas produces identical counts (`1`) and the same series fingerprint.

## Hosts

- linux - exercises Valgrind `sim`, `sched_setaffinity`, and cgroup scopes

## Closes

- [#139](https://github.com/kixel-ai/swole/issues/139)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - benefits from unified cross-host `sim` series across differing core counts
