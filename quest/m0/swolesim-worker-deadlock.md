# [M] Keep Tokio worker handoffs live in SwoleSim

## Goal

Fix the intermittent `guest deadlock: all threads in unbounded waits` in `run::swolesim_reactor`. [The observation refactor](https://github.com/kixel-ai/swole/pull/356) saw it on the second sample of `workers` on x86-64 NixOS. The unmodified [base runner](https://github.com/kixel-ai/swole/commit/b4eb4e3a7d464b13011df764ccd7da72c91f9148) also hit it on the fifth sample with `for _ in 0..64 { reactor::workers(rt); }` in the scratch benchmark, using Tokio 1.54.2.

## Plan

Trace the worker, timer and futex transitions leading into `reactor::check_deadlock`. Isolate the failing interleaving with a controlled handoff and fix the wait or wake that loses progress. Keep the positive worker case and both genuine deadlocks in `swolesim_rejects_epoll_deadlock` covered without retrying or adding a timeout.

## Hosts

- linux - SwoleSim runs on x86-64 Linux
