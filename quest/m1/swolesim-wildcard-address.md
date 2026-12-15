# [M] SwoleSim takes a guest socket on the wildcard address

## Goal

SwoleSim counts `moq-gst` `catalog` (moq-dev/moq), which, once SwoleSim lets a forked child hold reactor descriptors ([kixel-ai/swole#373](https://github.com/kixel-ai/swole/pull/373)), fails every case, with GStreamer's registry current, with `non-loopback socket address 0.0.0.0`: `moqsink`, pointed at `tcp://127.0.0.1:1`, names the IPv4 wildcard address in a socket call (moq-dev/moq's `kuic-sock` binds `[::]:0` and `0.0.0.0:0` for its sockets). The reference documents that a wildcard bind fails the run. With the registry stale, [the plugin scanner](/quest/m1/swolesim-gst-plugin-scanner.md) fails first.

## Plan

Find the call first: which socket syscall names `0.0.0.0` (a bind, or a connect or send to it, which Linux routes to loopback), from SwoleSim's `inet::address` panic with a guest backtrace or `strace -f` of the native bench.

## Waiting

- Maintainer: SwoleSim refuses a guest socket naming the wildcard address (`0.0.0.0` or `::`), as `docs/reference.md` documents, and `moq-gst` `catalog` now stops there. How should `sim` take it?
  - Emulate it as loopback (Recommended) - SwoleSim's sockets have only loopback addresses, so a socket bound to the wildcard receives exactly what one bound to `127.0.0.1` and `::1` would, and Linux sends to `0.0.0.0` over loopback too; no downstream change, and nothing leaves the process
  - Keep refusing it - downstreams such as moq-dev/moq bind loopback themselves under `sim`, changing code that runs in production for the simulator's sake

## Hosts

- linux - x86_64 Linux syscalls
