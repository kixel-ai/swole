# [L] SwoleSim runs tokio runtimes with epoll and eventfd

## Goal

SwoleSim counts benchmarks that build a tokio runtime (`Builder::new_current_thread().enable_all()` and the multi-thread runtime): `epoll_create1`, `epoll_ctl`, `epoll_wait`/`epoll_pwait`/`epoll_pwait2` and `eventfd2` work on guest-owned descriptors, instead of failing the run with `unsupported syscall 291`. A current-thread runtime repeats its count exactly; a multi-thread runtime is a threaded benchmark, resampled and labeled as the epic's threading rule has it. Cutover parity found three of `moq`'s 44 counted targets fail this way under SwoleSim and count under Valgrind: `moq-mux containers`, `moq-mux export`, and `moq-net auth` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)).

## Plan

- Emulate an epoll instance and an eventfd in the dispatcher rather than passing them to the host kernel, so readiness depends only on guest state: an eventfd's counter, a socketpair's buffered bytes, and the pinned clock.
- tokio built with its `signal` or `process` feature, as `moq`'s workspace builds it (`full`), also makes a `socketpair`, copies an end with `fcntl(F_DUPFD_CLOEXEC)`, and registers it with epoll, so emulate `AF_UNIX` `socketpair` the same way, as two guest-owned ends whose readiness is each other's writes, with `read`/`write`/`close` and that `fcntl` on them and on an eventfd.
- A wait with nothing ready and a timeout advances the pinned clock to the timeout, as `nanosleep` does; one with nothing ready, no timeout, and no other guest thread runnable fails loudly as a deadlock.
- A descriptor backed by the host (a socket or a file), registered with an epoll instance, fails loudly, since its readiness is the host's, not the guest's.
- Test with a fixture that builds a current-thread runtime with tokio's `full` features, spawns a task that wakes another through a channel and a `tokio::time::sleep`, and counts the same twice, and with `moq`'s three targets above.

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Switch swole sim default to SwoleSim](/quest/m1/swole-sim/cutover.md) - blocked by this
