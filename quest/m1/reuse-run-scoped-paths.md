# [S] Keep a result across runs whose cgroup scope differs

## Goal

A benchmark whose setup calls `std::thread::available_parallelism` is reused from a kept result when nothing it depended on moved, though its run's cgroup scope (`quest-gate-<uuid>.scope`) is gone by the next run. Today the kept record lists the scope's `cpu.max` and `cgroup.controllers` among the paths it observes again, so under `quest gate` every such benchmark reports `<scope>/cgroup.controllers changed` and is measured fresh (seen with a scratch benchmark run twice without `--no-cache`).

## Plan

- `inputs.rs` `launch_path` already names the paths a run's launch picked, which the host fingerprint leaves out. Reuse (`reuse.rs` `prepare` and `lookup`) has to keep what they decide, not their names: the thread count `available_parallelism` returned depends on the cgroup's effective `cpu.max`, so skipping the paths outright could reuse a count measured under another quota.
- Recommended: record the effective quota the walk resolved, or the benchmark's own thread count, as the input in place of each scope-named path, and observe it again by the same walk from the new run's scope.
- Decided 2026-11-29 (maintainer, /quest-run, picking #88): ✅ keep this follow-up (rejected: drop).

## Related

- [Reuse a kept result](https://github.com/kixel-ai/swole/pull/65) - the reuse this narrows
