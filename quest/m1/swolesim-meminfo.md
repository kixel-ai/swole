# [S] SwoleSim answers the memory size moq-relay's cache reads

## Goal

`moq-relay`'s `session` benchmarks count under SwoleSim instead of failing with `unpinned guest read from /proc/meminfo`, without letting the host's memory move a count. Found by [kixel-ai/swole#354](https://github.com/kixel-ai/swole/pull/354), whose pinned `/proc/stat` got them past their first failure: `moq_relay::cache::Config::init` sizes its pool by `sysinfo`'s total and available memory (and its process's cgroup limits) even when the benchmark sets a fixed capacity and no headroom. Which reads follow `/proc/meminfo` is not yet known.

## Plan

Decided 2026-12-13 (maintainer, /quest-run): ✅ synthesize a pinned `/proc/meminfo` (and whatever `sysinfo` reads after it, such as the process's cgroup memory limits) in SwoleSim beside the CPU files from [#354](https://github.com/kixel-ai/swole/pull/354), so any benchmark sized by memory counts configlessly and a measured call may read it too; the pinned sizes are fixed once and enter the fingerprint through a guest-view label as `CPUS` does (`crates/cargo-swole/src/fingerprint.rs`), so changing them starts a new series without a version bump (rejected: making `moq-relay`'s `cache::Config::init` skip probing host memory when capacity and headroom are both set, which leaves every other memory-sized benchmark failing). Any other kernel file keeps failing loudly, and [docs/reference.md](/docs/reference.md) lists the new files.

## Hosts

- linux - x86_64 Linux syscalls
