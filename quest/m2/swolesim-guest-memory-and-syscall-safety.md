# [M] Unify SwoleSim guest memory validation and harden signal/syscall/reactor boundaries

## Goal

Eliminate every path where a guest pointer, mapping transition, signal frame, or reactor/syscall argument can crash SwoleSim with a host SIGSEGV/`#GP`/panic or corrupt translator memory, by replacing inconsistent guest-memory checks with one permission-checked accessor layer and adding property and adversarial boundary proofs.

Non-goals: expanding SwoleSim's emulated Linux syscall surface beyond the frozen Rust benchmark + Tokio/`io_uring`/loopback/GStreamer boundary, or redesigning the fd table/path virtualization (tracked in [swolesim-fd-path-and-vpid-determinism](/quest/m3/swolesim-fd-path-and-vpid-determinism.md)).

## Plan

1. **Unify guest memory accessors with permission enforcement (`crates/swolesim/src/mem.rs`, `dispatch/mem.rs`, `dispatch/syscall.rs`, `reactor.rs`, `reactor/poll.rs`, `reactor/inet.rs`, `reactor/uring.rs`):**
   - Replace `reactor::check` (which calls `Mem::covers` with `prot = 0`, allowing `PROT_NONE` reads/writes and `PROT_READ` writes to crash Rust code with host SIGSEGV) and raw `d.output()`-only syscalls (`readlink`/`readlinkat`, `getdents64`, `getcwd`, `read`/`pread64`, pipe `write`/`writev`, and `SYS_futex` `FUTEX_WAKE`/`REQUEUE`/`WAKE_OP`/`sleep()`) with typed `Mem`/`Dbt` accessors (`read_guest`, `write_guest`, `copy_from_guest`, `copy_to_guest`, and `writable_prefix(addr, len)` for short-read syscalls) that enforce `PROT_READ`/`PROT_WRITE`, unprotect `code_pages`, and return `-EFAULT` cleanly.
   - Guard `OP_FUTEX_WAIT` (`reactor/uring.rs:508-511`) with `PROT_READ` and return `-EFAULT` CQE instead of crashing on `PROT_NONE`.
2. **Track VMA flags and fix `mmap`/`mremap`/`brk`/`mprotect`/loader edge cases (`crates/swolesim/src/mem.rs`, `dispatch/mem.rs`, `dispatch/syscall.rs`, `process.rs`, `loader.rs`):**
   - Track `DONTFORK` and `SHARED` flags on `Map`; strip `DONTFORK` entries in `process::fork` so `d.mem.maps` matches the kernel after `MADV_DONTFORK`.
   - Fix `mmap(MAP_FIXED)` partial-overlap returning `-EEXIST`, `mremap(MREMAP_MAYMOVE)` failing with `-ENOMEM` when `grow_in_place` hits a host ASLR mapping (and enforce `MREMAP_FIXED` region bounds), and bound `brk` below `ENV` so growth never depends on host ASLR.
   - Record `d.observe.library` / `libc` when `mprotect` upgrades a file mapping to `PROT_EXEC` (`dispatch/syscall.rs:148-151`).
   - Clean up already-mapped segments in `Elf::map` (`loader.rs:124-169`) when segment `k > 0` fails.
3. **Fix CPU/signal/fault-handler safety (`crates/swolesim/src/dispatch/syscall.rs`, `thread.rs`, `signal.rs`, `dispatch/mod.rs`):**
   - Validate canonical user-space FS base (`< TASK_SIZE_MAX`) in `arch_prctl(ARCH_SET_FS)` and `clone(CLONE_SETTLS)` before `swolesim_resume` executes `wrfsbase`.
   - In `signal::sigreturn` (`signal.rs:536-548`), reject non-zero reserved XSAVE header bytes `528..576` (preventing host `#GP` in `xrstor64`) and read `uc_stack.ss_flags` as `u32` (not `u64`).
   - In `signal::faulted` (`signal.rs:748-791`), avoid calling glibc `libc::signal` while guest `FS` is active (use raw `rt_sigaction` or restore `dbt_fs`), and use `wrapping_add` on `s.gpr[reg::RSP]`.
   - In `Dbt::translate` (`dispatch/mod.rs:578-586`), deliver a guest `SIGSEGV` when jumping to an unmapped or non-executable address instead of panicking SwoleSim.
4. **Fix syscall & reactor panic/correctness bugs (`crates/swolesim/src/dispatch/syscall.rs`, `dispatch/mod.rs`, `reactor.rs`, `reactor/inet.rs`, `reactor/uring.rs`):**
   - Replace guest-triggerable panics with errnos: `SYS_socket` (`AF_UNIX`), `reactor::fcntl(F_DUPFD|F_DUPFD_CLOEXEC)` when the requested descriptor is at or above the guest's `d.launch.nofile_soft`, and `Op::Multishot` `res > i32::MAX` overflow (`reactor/uring.rs:239-261, 345`). Preserve `d.unsupported` for host-only failures such as a lower host `RLIMIT_NOFILE`, so host limits cannot become exact guest results.
   - Fix `SYS_clone3` (`dispatch/syscall.rs:866-875`) to reject `flags & 0xff != 0`, `exit_signal > 0xff`, and mismatched `stack`/`stack_size` with `-EINVAL`.
   - Call `reactor::futex_wake(self, thread.clear_tid, 1, u32::MAX)` in `Dbt::exit_thread` (`dispatch/mod.rs:853-859`) so `IORING_OP_FUTEX_WAIT` on thread join does not deadlock.
   - Remove `IORING_FEAT_MIN_TIMEOUT` (`1 << 15`) from `reactor/uring.rs:42` `FEATURES` until `min_wait_usec != 0` is supported.
   - Support `SYS_shutdown` and `getsockopt(SO_ERROR|SO_TYPE)` on `AF_UNIX` `Kind::Stream` socketpairs; fix `Socket::bind` excluding `State::Connected` sockets under `SO_REUSEADDR`/`SO_REUSEPORT`; accept 1-byte `IP_TOS` in `setsockopt`; reject negative `i32` `socklen_t` in `sized()`; avoid `check_deadlock` false positives on invalid `FUTEX_WAIT_BITSET` (`val3 == 0`) and signal-waiting `epoll_pwait(-1)`.
5. **Mechanical proofs & tests:**
   - Property-test `Mem` (`mem/test.rs`) against a page-table reference oracle across `insert`/`remove`/`protect`/`discard`/`gap`/`covers_prot`/`protect_code`/`unprotect_code`, checking non-overlap, file-offset splits, `VmaFlags`, and `dropped_code`.
   - Add fail-closed adversarial memory-boundary tests feeding `PROT_NONE`, `PROT_READ`, unmapped, wrapping, and host-heap addresses to syscalls, reactor ops, and `io_uring`, proving clean `-EFAULT` with zero host crashes.
   - Expand `signal/test.rs` (frame <-> `sigreturn` round-trip, non-zero reserved XSAVE bytes `528..576`, `SS_AUTODISARM`, `RSP` wraparound), `loader/test.rs` (`Elf::map` partial-failure cleanup and `fits()`), and `reactor/uring/test.rs` (`OP_FUTEX_WAIT` + thread exit, `AF_UNIX` shutdown, TCP rebind, `check_deadlock`).

## Related

- [swolesim-zygote-and-lifecycle-safety](/quest/m2/swolesim-zygote-and-lifecycle-safety.md) - consumes `DONTFORK`/`SHARED` VMA flags at the zygote barrier
- [swolesim-fd-path-and-vpid-determinism](/quest/m3/swolesim-fd-path-and-vpid-determinism.md) - follow-on structural rewrite of fd/path/vpid virtualization
- [swolesim-aarch64/linux-loader](/quest/m3/swolesim-aarch64/linux-loader.md) - shares `mem.rs`, `loader.rs`, and `signal.rs` contracts

## Hosts

- linux
- x86_64
