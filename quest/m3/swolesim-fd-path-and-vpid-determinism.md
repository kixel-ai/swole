# [M] Close SwoleSim determinism leaks with unified fd, path, and vpid tables

## Goal

Close all remaining host-environment and determinism leaks in SwoleSim's Linux runtime by consolidating descriptor tracking into one `FdEntry` table, canonicalizing virtual `/proc`/`/dev` paths before interception, isolating host `SIG_IGN`, and virtualizing forked child PIDs, proved by automated leak and repeatability tests.

Non-goals: emulating general Linux beyond the frozen Rust benchmark + Tokio/`io_uring`/loopback/GStreamer boundary, or adding new syscalls.

## Plan

1. **Consolidate descriptor tracking into one fd table (`crates/swolesim/src/dispatch/mod.rs`, `dispatch/syscall.rs`, `reactor.rs`, `process.rs`):**
   - Replace the 8 scattered fd collections (`file_fds`, `written_fds`, `socket_fds`, `virtual_fds`, `launch.pipes`, `launch.outputs`, `reactor.files`, `reactor.forked`) and hardcoded `matches!(a[0], 1 | 2)` (`dispatch/syscall.rs:907`) with one `BTreeMap<i32, FdEntry>` owning kind, `cloexec`, and measured-call write eligibility.
   - Remove fd `0` (stdin) from `outputs` (`process.rs:88`) and stop allowing measured-call writes to fd 1/2 after a guest closes and reuses them for a host file.
   - Enforce `d.launch.nofile_soft` consistently across every fd-creating syscall (`open`/`openat`, `dup`/`dup2`/`dup3`, `socket`, `socketpair`, `fcntl(F_DUPFD*)`, `epoll_create1`, `eventfd2`, `io_uring_setup`, etc.) so `EMFILE`/`EBADF` never depends on host `ulimit -n`.
2. **Canonicalize `(dirfd, path)` before `/proc`, `/sys`, and `/dev/tty` routing (`crates/swolesim/src/dispatch/syscall.rs`, `dispatch/vfile.rs`, `inputs.rs`):**
   - Resolve `(dirfd, raw_path)` into a canonical `GuestPath` before matching `/proc/self/exe`, `/proc/thread-self/exe`, `/proc/<vpid>/exe`, `/proc/self/maps`, `/proc/self/cmdline`, `/dev/tty`, and `pinned_file` so relative/non-canonical paths (`/proc/./self/exe`, `readlinkat(proc_self_fd, "exe")`, `/dev/./tty`, `openat(proc_fd, "meminfo")`) cannot bypass interception and leak the host `cargo-swole` binary or host metadata.
   - Honor `O_DIRECTORY`, `O_CLOEXEC`, and `O_ACCMODE` on virtual files (`dispatch/vfile.rs:129-148`).
   - Check `!observe::pseudo(&path)` on `getdents64` so setup cannot enumerate host `/proc/self/task` (real host TID), `/proc/self/fd`, or `/sys/devices/system/cpu`, and stop silently dropping `/proc/self/*` observations in `Trace::file` (`inputs.rs:73-77`).
3. **Isolate host signals and virtualize child PIDs (`crates/swolesim/src/implementation.rs`, `signal.rs`, `process.rs`, `dispatch/mod.rs`, `dispatch/syscall.rs`):**
   - Stop copying host `SIG_IGN` into fresh guests (`implementation.rs:513`: `launch.ignored |= signal::host_ignored()`), pinning fresh guest signal dispositions deterministically.
   - Assign deterministic child vpids (`4243, 4244, ...`) with a parent `vpid <-> host_pid` table across `fork`/`wait4`/`waitid`/`kill` so real host PIDs never leak into guest strings/hashes or collide with `vpid == 4242`.
   - Preserve `CLONE_CHILD_CLEARTID` in `process::fork`, reset `FAILED.image` on `fork` after `execve`, guard against forking while another guest thread is tearing down in `Step::Stop`, and handle `CLONE_VM | CLONE_VFORK` / `SYS_vfork` honestly (either proper parent-wait + `posix_spawn` error propagation or fail-closed refusal instead of silently returning `0` on failed `posix_spawn`).
4. **Mechanical proofs & tests:**
   - Add determinism/leak tests covering: closing fd 1/2 and opening a file before measured write; `readlink("/proc/thread-self/exe")`, `readlink("/proc/./self/exe")`, `readlinkat(proc_self_fd, "exe")`, `open("/dev/./tty")`, and `getdents64("/proc/self/task")`; host `SIG_IGN` isolation; `RLIMIT_NOFILE` enforcement under varying host `ulimit -n`; and repeatable child vpids across runs.
   - Expand `crates/swolesim/src/syscall/test.rs` with a mechanical completeness check asserting every dispatched `SYS_*` is named in `syscall::describe`.

## Related

- [swolesim-guest-memory-and-syscall-safety](/quest/m2/swolesim-guest-memory-and-syscall-safety.md) - prerequisite memory-safety and VMA hardening
- [swolesim-aarch64/linux-loader](/quest/m3/swolesim-aarch64/linux-loader.md) - benefits from unified fd/path/vpid runtime

## Required

- [swolesim-guest-memory-and-syscall-safety](/quest/m2/swolesim-guest-memory-and-syscall-safety.md) - lands the memory and VMA invariants before fd/path/vpid restructuring

## Hosts

- linux
- x86_64
