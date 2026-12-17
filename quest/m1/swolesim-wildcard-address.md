# [M] SwoleSim takes a guest socket on the wildcard address

## Goal

SwoleSim counts `moq-gst` `catalog` (moq-dev/moq), which, once SwoleSim lets a forked child hold reactor descriptors ([kixel-ai/swole#373](https://github.com/kixel-ai/swole/pull/373)), fails every case, with GStreamer's registry current, with `non-loopback socket address 0.0.0.0`: `moqsink`, pointed at `tcp://127.0.0.1:1`, names the IPv4 wildcard address in a socket call (moq-dev/moq's `kuic-sock` binds `[::]:0` and `0.0.0.0:0` for its sockets). The reference documents that a wildcard bind fails the run. With the registry stale, [the plugin scanner](/quest/m1/swolesim-gst-plugin-scanner.md) fails first.

## Plan

Find the call first: which socket syscall names `0.0.0.0` (a bind, or a connect or send to it, which Linux routes to loopback), from SwoleSim's `inet::address` panic with a guest backtrace or `strace -f` of the native bench.

Decided 2026-12-17 (maintainer, /quest-run): ✅ Emulate wildcard socket addresses (0.0.0.0 and ::) as loopback in SwoleSim (rejected: keep refusing it and forcing downstreams to bind loopback under sim).

## Hosts

- linux - x86_64 Linux syscalls
