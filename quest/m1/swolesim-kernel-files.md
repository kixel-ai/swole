# [S] SwoleSim answers the kernel files real benchmarks read

## Goal

SwoleSim counts a benchmark whose code reads a kernel file's contents, instead of failing with `unpinned guest read from <path>` (setup) or `its measured call called openat on <path>`, without letting the host's contents move a count. Found by cutover parity on `moq` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)):

- `/sys/devices/system/cpu/online` (glibc's `get_nprocs`): `kio` `channel` and `contended`, `kuic-sock` `admission`, `moq-net` `group`, `session` and `track`.
- `/proc/stat`: `moq-relay` `session`.
- `/proc/sys/vm/overcommit_memory`, which glibc's allocator opens inside a measured call: `moq-video` `openh264`.

## Plan

Synthesize each file's contents as a virtual descriptor, as SwoleSim already does for `/proc/self/maps` and `/proc/self/cgroup`, from what the guest is shown rather than the host: one online and possible CPU, matching the one CPU `sched_getaffinity` presents; a `/proc/stat` naming that CPU with zero times; and `overcommit_memory` as Linux's default, `0`. Being pinned, a measured call may read them too. Any other kernel file keeps failing loudly, and [docs/reference.md](/docs/reference.md) lists the files SwoleSim synthesizes.

Decided 2026-12-12 (maintainer, /quest-run): ✅ synthesize pinned contents, so counts stay host-independent and the allocator's measured-call read of `overcommit_memory` counts too (rejected: passing setup's reads through to the host, path-only, as Valgrind's preload did, which lets the host's CPU count and clock ticks reach the guest and still fails `openh264`'s measured read).

## Hosts

- linux - x86_64 Linux syscalls
