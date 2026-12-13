# [S] SwoleSim handles setup's descriptor flags, statfs, and inotify

## Goal

SwoleSim counts the `moq` benchmarks that fail on a call it does not handle yet, found by cutover parity ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)):

- `unsupported fcntl operation 3` (`F_GETFL` on a host descriptor): `moq-auth` `verify`.
- `unsupported syscall 137` (`statfs`): `moq-gst` `catalog`.
- `unsupported syscall 294` (`inotify_init1`): `moq-uring` `worker_turns`.

## Plan

- `F_GETFL` and `F_SETFL` on a host descriptor pass to the host outside a measured call, as `F_GETFD` does.
- `statfs` and `fstatfs` outside a measured call pass to the host, entering the series as a stat does: the filesystem's type only, since free space and inode counts move run to run.
- `inotify_init1` makes a reactor descriptor whose watches never fire, which `epoll` can wait on, since nothing outside the guest changes its files while it runs.

## Hosts

- linux - x86_64 Linux syscalls
