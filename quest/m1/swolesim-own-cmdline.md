# [S] SwoleSim answers a guest's own command line

## Goal

SwoleSim counts `moq-gst` `catalog`, which fails setup with `unpinned guest read from /proc/<pid>/cmdline` once SwoleSim handles its `statfs` and `/proc/filesystems` ([kixel-ai/swole#357](https://github.com/kixel-ai/swole/pull/357)): GStreamer reads its own process's command line by its pid.

## Plan

Answer `/proc/self/cmdline`, `/proc/thread-self/cmdline`, and `/proc/<the guest's pid>/cmdline` with a virtual descriptor holding the guest's own `argv` as launched (kept on `Dbt` at load and on `execve`), which is already guest input and the same bytes the guest's stack holds, so a measured call may read it too. Any other process's `/proc/<pid>` keeps failing loudly. List it beside SwoleSim's other synthesized files in [docs/reference.md](/docs/reference.md).

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Kernel files](/quest/m1/swolesim-kernel-files.md) - the same virtual-file mechanism
