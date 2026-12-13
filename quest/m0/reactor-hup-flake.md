# [S] Stop linux_reactor's hang-up check from racing concurrent spawns

## Goal

`cargo-swole`'s `run::linux_reactor` no longer fails natively at `tests/integration/run/reactor.rs`'s `readiness` with `epoll_wait(ep, …, 0)` returning 0 right after `drop(a)`. It failed once in a full `just ci` on azure-x64 while validating [kixel-ai/swole#363](https://github.com/kixel-ai/swole/pull/363), and passed in every narrower run of the same code.

## Plan

The likely root cause: the integration binary runs tests in parallel, and many of them spawn processes. A spawn copies the parent's descriptor table until the child's exec. During that window, `drop(a)` releases only one reference to the Unix socket, so the peer sees no hang-up when the zero-timeout `epoll_wait` runs. Confirm it first without loading the host: hold a forked child open across the `drop(a)` in a scratch variant, which should fail every time. Then make the hang-up independent of other threads' descriptor tables: `shutdown(Shutdown::Both)` before the drop raises EPOLLHUP on the peer at once. Extend SwoleSim's Unix-pair `shutdown` if `swolesim_reactor` needs it, so both modes keep running the same fixture.

## Hosts

- linux - native epoll semantics
