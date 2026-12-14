# [M] SwoleSim runs GStreamer's plugin scanner

## Goal

SwoleSim counts `moq-gst` `catalog` (moq-dev/moq) when GStreamer's registry is missing or stale, as on a fresh host. `gst::init` then spawns `gst-plugin-scanner` over three host pipes, which SwoleSim now follows through the fork, GLib's `close_range`, and the exec ([kixel-ai/swole#373](https://github.com/kixel-ai/swole/pull/373)). It then fails in both processes: the parent's `ppoll` (`unsupported syscall 271`) on its `GstPoll`, which holds the pipes beside its own control `socketpair`, a reactor descriptor, and the scanner's `dup` (`unsupported syscall 32`).

## Plan

Reproduce with `GST_REGISTRY` pointed at a fresh path: `swole sim` passes the variable through to the guest. Answer `dup` as `dup2` does, tracking the copy. Answer `poll` and `ppoll` over the guest's descriptors: reactor ones from their readiness, host pipes from the host, in one wait that a reactor change or a host pipe's readiness ends, and that a signal interrupts as `epoll_pwait` does. Fail loudly on a descriptor of any other kind.

## Hosts

- linux - x86_64 Linux syscalls
