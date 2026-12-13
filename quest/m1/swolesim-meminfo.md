# [M] SwoleSim answers the memory size moq-relay's cache reads

## Goal

`moq-relay`'s `session` benchmarks count under SwoleSim instead of failing on an unpinned read, without letting the host's memory or processes move a count. [kixel-ai/swole#365](https://github.com/kixel-ai/swole/pull/365) pinned `/proc/meminfo`, which got them past `unpinned guest read from /proc/meminfo`. They now fail at `unpinned guest read from /proc/uptime`. When its own cgroup v2 walk finds no limit (as under SwoleSim's empty `/proc/self/cgroup`), `moq_relay::cache::cgroup_limit` falls back to `sysinfo`'s per-process cgroup limits. `sysinfo` 0.40's `refresh_processes_specifics` for the current pid then reads:

- `/proc/uptime`
- `/proc/<pid>/status`
- `/proc/<pid>/stat`, through an `O_PATH` open of `/proc/<pid>` and an `openat` inside it
- a listing of `/proc/<pid>/task` (its default `ProcessRefreshKind` refreshes tasks)
- `/proc/<pid>/cgroup` (and, past a non-empty membership, `mountinfo`)

SwoleSim serves only absolute pinned paths today, with no directory descriptors or listings.

## Plan

Decided 2026-12-13 (maintainer, /quest-run): ✅ synthesize a pinned `/proc/meminfo` (and whatever `sysinfo` reads after it, such as the process's cgroup memory limits) in SwoleSim beside the CPU files from [#354](https://github.com/kixel-ai/swole/pull/354), so any benchmark sized by memory counts configlessly and a measured call may read it too. The pinned sizes are fixed once and enter the fingerprint through a guest-view label as `CPUS` does (`crates/cargo-swole/src/fingerprint.rs`), so changing them starts a new series without a version bump. Rejected: making `moq-relay`'s `cache::Config::init` skip probing host memory when capacity and headroom are both set, which leaves every other memory-sized benchmark failing. Any other kernel file keeps failing loudly, and [docs/reference.md](/docs/reference.md) lists the new files. [#365](https://github.com/kixel-ai/swole/pull/365) landed the `/proc/meminfo` part.

## Waiting

- Maintainer: the reads after `/proc/meminfo` are a per-process `/proc/<pid>` tree, which needs a new virtual-directory mechanism, not more pinned files. Keep the plan of synthesizing them in SwoleSim, or fix this one benchmark in moq-relay?
  - Fix in moq-relay (Recommended) - its `sysinfo` fallback exists for cgroup v1, so skip it when `/proc/self/cgroup` names no v1 memory controller (an empty or v2-only membership). It's a small moq change, the `/proc/meminfo` half already serves every memory-sized benchmark, and SwoleSim keeps failing loudly on `/proc/<pid>` reads no other benchmark has needed yet.
  - Synthesize `/proc/<pid>` in SwoleSim - serve the guest pid's `status`, `stat`, `task/` listing and `cgroup` (plus `/proc/uptime` from the pinned boot clock) through virtual directory descriptors and `getdents64`, so any `sysinfo` process refresh of the current process counts configlessly. It needs pinned `stat` fields (start time, `comm`) to choose and fingerprint.

## Hosts

- linux - x86_64 Linux syscalls
