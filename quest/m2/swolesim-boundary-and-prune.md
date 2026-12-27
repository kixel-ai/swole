# [M] Freeze SwoleSim kernel emulation and prune archived rust2 quirks

## Goal

SwoleSim's boundary is explicitly frozen to Rust benchmarking plus the existing Tokio/`io_uring`/loopback/GStreamer-scanner reactor that `moq` actively uses, and the CPython/Node/libuv-only emulation and stale `kixel-ai/rust2` doc references added for archived `rust2` are removed.

## Plan

Decided 2026-12-27 (maintainer, `/quest-plan`): ✅ freeze SwoleSim's kernel-emulation surface, prune archived `rust2`-only quirks (CPython/Node/libuv emulation and stale `rust2` links), keep the reactor subsystems `moq` actively uses (`io_uring`, loopback TCP/UDP, `epoll`/`eventfd`/`inotify`, `poll`/`ppoll`/`dup`/`fsync` for `moq-gst`, and `SOCK_SEQPACKET` for Rust's `std::process::Command`), and keep generic `--program` Callgrind-bracketed Rust/C execution (rejected: keeping all CPython/Node emulation; dropping `--program` and the `io_uring`/loopback/`gst` reactor altogether; leaving SwoleSim untouched).

Scope to remove and verify (from `#407`, `#415`, and `#496`):

- Delete `crates/cargo-swole/src/swolesim/reactor/pipe.rs` (libuv nonblocking `pipe2(O_NONBLOCK)` in-memory pipe emulation) and its wiring in `reactor.rs` and `dispatch.rs`.
- Remove inherited stdio nonblocking (`FIONBIO` / `F_SETFL` `O_NONBLOCK` on stdin/stdout/stderr, `stdio_flags` / `set_stdio_nonblock` in `dispatch.rs` and `process.rs`) and `tests/integration/run/stdio.rs`.
- Remove CPython/Node-only syscalls and special cases in `crates/cargo-swole/src/swolesim/dispatch.rs` after verifying no Rust `std`, Tokio, `moq-uring`, or `moq-gst` benchmark needs them:
  - `SYS_sysinfo`, `SYS_capget`, `SYS_pidfd_open`, `SYS_getrusage`, `SYS_clock_getres`, `SYS_sched_getscheduler`, `SYS_sched_getparam`, `PR_SET_VMA_ANON_NAME`, `FIOCLEX`,
  - CPython `.pyc` `lseek(SEEK_CUR)` on written files and untracked stdio `lseek` `ESPIPE`,
  - `/proc/<pid>/maps` full-path libffi exposure (keep `/proc/self/maps` filename-only view that glibc reads at startup).
- Keep `SOCK_SEQPACKET` host `socketpair` (needed by Rust's `std::process::Command` failed-exec channel), `fork`/`execve`, and `poll`/`ppoll`/`dup`/`fsync` (`moq-gst`'s plugin scanner). Trim `tests/integration/run/runtime.rs` to keep only the Rust `Command` tests (or fold that test into `tests/integration/run.rs` and delete `runtime.rs`).
- Update `docs/reference.md`:
  - Remove the CPython/Node/libuv paragraphs and stale `kixel-ai/rust2` links (`just ffi count` and `rust2`'s `valgrind.yml` workflow).
  - Document the explicit SwoleSim scope boundary: compute, memory, allocation, and the existing Tokio/`io_uring`/loopback/GStreamer-scanner reactor; direct multi-language runtimes, real I/O, and unsupported kernel ABIs to `swole bench`.
- Update `AGENTS.md` to record that SwoleSim's kernel-emulation surface is frozen (no new non-Rust runtime or general Linux kernel subsystems).
- Only bump `swolesim::BACKEND` / `POLICY` if any surviving Rust benchmark's behavior or fingerprint changes; verify all repeatability tests and `just ci` pass.

## Related

- [extract-swolesim-crate](/quest/m2/extract-swolesim-crate.md) - extracts `swolesim` into its own workspace crate after this pruning lands
