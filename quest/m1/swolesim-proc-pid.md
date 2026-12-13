# [M] SwoleSim answers sysinfo's process refresh moq-relay's cache makes

## Goal

`moq-relay`'s `session` benchmarks count under SwoleSim instead of failing with `unpinned guest read from /proc/uptime`, without letting the host move a count. Found by [kixel-ai/swole#365](https://github.com/kixel-ai/swole/pull/365), whose pinned `/proc/meminfo` got them past their previous failure: when its own cgroup v2 walk finds no limit (as under SwoleSim's empty `/proc/self/cgroup`), `moq_relay::cache::cgroup_limit` falls back to `sysinfo`'s per-process cgroup limits, and `sysinfo` 0.40's `refresh_processes_specifics` for the current pid reads `/proc/uptime`, `/proc/<pid>/status`, opens `/proc/<pid>` `O_PATH` and `openat`s `stat` in it, lists `/proc/<pid>/task` (its default `ProcessRefreshKind` refreshes tasks), and reads `/proc/<pid>/cgroup` (and, past a non-empty membership, `mountinfo`). SwoleSim serves only absolute pinned paths today, with no directory descriptors or listings.

## Waiting

- Maintainer: where should `moq-relay`'s `session` benchmarks get past sysinfo's per-process refresh?
  - Fix in moq-relay (Recommended) - its sysinfo fallback exists for cgroup v1, so skip it when `/proc/self/cgroup` names no v1 memory controller (an empty or v2-only membership); a small moq change, and SwoleSim keeps failing loudly on `/proc/<pid>` reads no other benchmark has needed yet
  - Synthesize `/proc/<pid>` in SwoleSim - serve the guest pid's `status`, `stat`, `task/` listing, and `cgroup` (plus `/proc/uptime` from the pinned boot clock) through virtual directory descriptors and `getdents64`, so any `sysinfo` process refresh of the current process counts configlessly; a new virtual-directory mechanism and pinned `stat` fields (start time, `comm`) to choose and fingerprint

## Hosts

- linux - x86_64 Linux syscalls
