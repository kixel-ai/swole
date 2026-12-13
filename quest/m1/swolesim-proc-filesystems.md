# [XS] SwoleSim answers the kernel's filesystem list

## Goal

SwoleSim counts `moq-gst` `catalog`, which fails setup with `unpinned guest read from /proc/filesystems` once SwoleSim handles its `statfs` ([kixel-ai/swole#357](https://github.com/kixel-ai/swole/pull/357)), without letting the host's list of filesystems move a count.

## Plan

Synthesize the file as a virtual descriptor as [SwoleSim answers the kernel files real benchmarks read](/quest/m1/swolesim-kernel-files.md) does its files, with a fixed list naming the filesystems a stock x86-64 Linux kernel registers, and list it beside them in [docs/reference.md](/docs/reference.md).

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Kernel files](/quest/m1/swolesim-kernel-files.md) - the same virtual-file mechanism and pinning decision
