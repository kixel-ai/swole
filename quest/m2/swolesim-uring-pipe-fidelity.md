# [S] Fix io_uring/pipe CI flakes (#476, #479), reactor pipe fcntl, and --program cache reset

## Goal

Native `run::linux_uring` and `run::linux_runtime` integration tests pass reliably under signal interruption and constrained `fs.pipe-user-pages-soft` quotas, SwoleSim supports `F_GETPIPE_SZ`/`F_SETPIPE_SZ` on nonblocking reactor pipes without panicking, and multi-dump `--program` processes reset SwoleSim's simulated cache and branch-predictor state after each dump so simulated cache/predictor counts do not leak from case N into case N+1.

Non-goals: changing SwoleSim's documented eager `SETUP_DEFER_TASKRUN` behavior (`uring.rs:30-31`); adding `SETUP_SUBMIT_ALL` prep-error early-stop emulation; incrementing `cq.overflow` under `IORING_FEAT_NODROP`; warming Cargo `sim` caches or bumping `EVENTS` / `SWOLE_PROTOCOL`; isolating shared-process heap allocator state across cases in one `--program` binary (documented as a remaining order effect).

## Hosts

- linux - `io_uring` and SwoleSim run on Linux
- x86_64 - SwoleSim simulates x86_64 Linux guests

## Plan

- **Close [#479](https://github.com/kixel-ai/swole/issues/479) (`EINTR` retry and OS error reporting in `epoll_wait`):**
  - In `crates/cargo-swole/tests/integration/run/uring.rs:193` (`assert_eq!(libc::epoll_wait(ep, &mut event, 1, 60_000), 1)`) and `crates/cargo-swole/tests/integration/run/runtime.rs:40`: Linux never restarts `epoll_wait` under `SA_RESTART`. After `AsyncCancel`, Linux releases the closed socket asynchronously (`delayed_fput`), so `epoll_wait(..., 60_000)` briefly blocks and returns `-1` with `EINTR` when a signal (e.g., `SIGCHLD` from parallel tests) arrives.
  - Wrap blocking `epoll_wait` calls in a small helper that retries on `EINTR` (computing remaining deadline for finite timeouts) and prints `std::io::Error::last_os_error()` on failure instead of asserting `== 1` against `-1`.
- **Close [#476](https://github.com/kixel-ai/swole/issues/476) (native actual pipe capacity + SwoleSim reactor `F_GETPIPE_SZ`/`F_SETPIPE_SZ`):**
  - `crates/cargo-swole/tests/integration/run/runtime.rs:56-80` hardcodes a 16-page pipe capacity on native Linux, failing when parallel test load triggers `fs.pipe-user-pages-soft` and the kernel caps new pipes to 2 pages.
  - Meanwhile, SwoleSim implements `F_GETPIPE_SZ` (returning `1 << 16`) and `F_SETPIPE_SZ` (returning `-EPERM`) only for blocking host pipes (`crates/cargo-swole/src/swolesim/dispatch.rs:2204-2218`), while `crates/cargo-swole/src/swolesim/reactor.rs:419-456` panics (`unsupported reactor fcntl 1032` / `1031`) on nonblocking reactor pipes.
  - Add `libc::F_GETPIPE_SZ` (returning `(pipe::PAGES * pipe::PAGE) as i64 = 65536` for `Kind::Pipe`, `-EBADF` for non-pipe reactor descriptors, matching Linux) and `libc::F_SETPIPE_SZ` (returning `-EPERM` for `Kind::Pipe` matching `dispatch.rs:2216`, `-EBADF` for non-pipe reactor descriptors) in `crates/cargo-swole/src/swolesim/reactor.rs:419-456`.
  - Update `tests/integration/run/runtime.rs` to query actual pipe capacity via `fcntl(fd, F_GETPIPE_SZ)` on both native and SwoleSim, assert that SwoleSim always exposes the pinned 16-page (`65536`-byte) capacity while native exercises the kernel's actual capacity (`pages >= 2`), and restructure the fill/partial-write/drain sequence so the core assertions fit within 2 pages (filling page 1, filling remaining pages up to `pages`, verifying `EAGAIN`, partial-page read-before-wake, and page release) while running the 3-page short-write packing check only when `pages >= 4` (which always runs under SwoleSim's 16-page pipe and normal native pipes).
- **Reset simulated cache/predictor state after `DUMP_STATS` for `--program` isolation (`crates/cargo-swole/src/swolesim/sim.rs:407-416`, `dispatch.rs`):**
  - `Sim::zero()` zeroes `costs`, `runs`, `shadow`, `calls`, and `detail`, leaving `i1`, `d1`, `ll`, `gshare`, and `btb` populated from earlier cases in multi-dump `--program` processes.
  - Add `Sim::reset_model(&mut self)` (resetting `i1`, `d1`, `ll`, `gshare`, and `btb` to initial state) and call it **after each `DUMP_STATS`** (not inside `ZERO_STATS`), so multi-case `--program` runs isolate simulated cache/predictor state between cases while preserving `--program` binaries that run `START_INSTRUMENTATION -> warmup -> ZERO_STATS -> measure -> DUMP_STATS`. Raise `BACKEND` (`crates/cargo-swole/src/swolesim/mod.rs:28`, sharing one bump with [sim-function-scoped-counting](/quest/m2/sim-function-scoped-counting.md) if both land before the next release) so pre- and post-reset multi-dump `--program` counts never merge under one `metrics.json` fingerprint. Document shared-process heap allocator state as a remaining cross-case order effect in `docs/reference.md`.
- **Verification:**
  - Run both native and SwoleSim `run::linux_uring` and `run::linux_runtime` integration tests covering `F_GETPIPE_SZ`/`F_SETPIPE_SZ` on nonblocking reactor pipes (plus `-EBADF` on non-pipe fds like `eventfd`), 2-page-safe pipe behavior, and `EINTR`-safe `epoll_wait` after `AsyncCancel`.
  - Add a multi-case `--program` integration test with non-allocating / address-stable cases verifying bit-identical `Ir`, `I1mr`, `D1mr`, `ILmr`, `DLmr`, `Bcm`, `Bim`, and `estimated cycles` in `[A, B]` vs `[B, A]` order, plus verifying `warmup -> ZERO_STATS -> measure -> DUMP_STATS` preserves warmed caches across `ZERO_STATS`.

## Closes

- [#476](https://github.com/kixel-ai/swole/issues/476)
- [#479](https://github.com/kixel-ai/swole/issues/479)

## Related

- [https://github.com/kixel-ai/swole/pull/462](https://github.com/kixel-ai/swole/pull/462) - SwoleSim syscall memory safety (merged)
- [sim-function-scoped-counting](/quest/m2/sim-function-scoped-counting.md) - shares the next SwoleSim `BACKEND` fingerprint bump
- [swolesim-stdio-nonblock](/quest/m2/swolesim-stdio-nonblock.md) - touches SwoleSim pipe handling
