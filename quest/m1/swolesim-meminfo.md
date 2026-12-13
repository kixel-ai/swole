# [S] SwoleSim answers the memory size moq-relay's cache reads

## Goal

`moq-relay`'s `session` benchmarks count under SwoleSim instead of failing with `unpinned guest read from /proc/meminfo`, without letting the host's memory move a count. Found by [kixel-ai/swole#354](https://github.com/kixel-ai/swole/pull/354), whose pinned `/proc/stat` got them past their first failure: `moq_relay::cache::Config::init` sizes its pool by `sysinfo`'s total and available memory (and its process's cgroup limits) even when the benchmark sets a fixed capacity and no headroom. Which reads follow `/proc/meminfo` is not yet known.

## Waiting

- Maintainer: Where should `moq-relay` `session`'s read of the host's memory be pinned?
  - Synthesize it in SwoleSim (Recommended) - a pinned `/proc/meminfo` (and whatever `sysinfo` reads after it) beside the CPU files, so any benchmark sized by memory counts configlessly; the pinned size is a fingerprint input to choose once
  - Fix it in moq-relay - `cache::Config::init` skips probing host memory when capacity and headroom are both set, leaving SwoleSim's list unchanged; other memory-sized benchmarks still fail loudly

## Hosts

- linux - x86_64 Linux syscalls
