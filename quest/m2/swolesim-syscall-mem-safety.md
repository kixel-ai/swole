# [M] Harden SwoleSim guest memory validation, arithmetic bounds, and runtime stability

## Goal

SwoleSim rejects out-of-range guest addresses, overflowing lengths, and invalid syscall/reactor arguments with Linux-faithful `-EFAULT`/`-EINVAL`/`-EAGAIN` or fatal guest `SIGSEGV` instead of host translator segfaults, address-space corruption, or panics; tracks `reallocarray`/`valloc`/`pvalloc` cleanly; reuses mapped DSO files without leaking `libc::mmap` mappings; and flushes its JIT code cache on exhaustion instead of crashing.

Non-goals: weakening SwoleSim's fail-loud contract for genuinely unsupported syscalls, ioctls, socket control messages, or `io_uring_register` opcodes (which must continue failing the run per `AGENTS.md`); changing simulated instruction/cache counts on existing passing benchmarks.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ fix all verified SwoleSim guest-memory, overflow, loader, signal, heap-hook, DSO-mmap-leak, and JIT-exhaustion hazards in one `m2` quest while preserving SwoleSim's fail-loud behavior on unsupported syscalls and opcodes (rejected: softening unsupported syscall/opcode panics into silent `-ENOSYS`/`-EINVAL`, which could hide unsimulated work).

Implementation guidance:

- **Checked page rounding & zero-length memory syscalls (`crates/cargo-swole/src/swolesim/mem.rs`, `dispatch.rs`):**
  - Replace unchecked `(x + PAGE - 1) & !(PAGE - 1)` in `mem::up` (`mem.rs:32`) with checked rounding (`try_up` / `checked_add`) and check `a[0].checked_add(len)` across `brk` (`dispatch.rs:2720-2745`), `mmap` (`dispatch.rs:2591`), `mremap` (`dispatch.rs:2673`), `munmap` (`dispatch.rs:1328`), `mprotect` (`dispatch.rs:1337`), and `madvise` (`dispatch.rs:2288`) so `brk(u64::MAX)` returns the current `brk` instead of wrapping to `0` and unmapping the guest address space.
  - Handle Linux-valid zero-length `mprotect(p, 0, prot)` and `madvise(p, 0, advice)` (checking page alignment and returning `0`) and return `-EINVAL` for `munmap(p, 0)` instead of panicking on `Mem::covers(p, p)` (`mem.rs:42-48`).
- **Guest pointer validation (`mem.rs`, `dispatch.rs`, `observe.rs`, `process.rs`):**
  - Add permission-aware range validation on `Mem` (`covers_prot(start, end, prot)`) and validate guest buffers before dereferencing in `SYS_getrandom` (`dispatch.rs:1428-1436`), `SYS_clock_gettime` (`1437-1443`), `SYS_gettimeofday` (`1455-1463`), `SYS_time` (`1464-1473`), `SYS_nanosleep`/`SYS_clock_nanosleep` (`1483`), `SYS_sched_getaffinity` (`1505-1508`), `SYS_readlink`/`SYS_readlinkat` (`1514-1546`), `SYS_rt_sigprocmask` (`2317-2338`), and `process::strings` (`process.rs:160`, verifying NUL termination across mapped memory instead of checking 1 byte before `CStr::from_ptr`), returning `-EFAULT` instead of crashing the host translator.
  - Guard `observe::getenv` against `arg == 0` (returning NULL as glibc does) and non-UTF-8 env var names (preserving raw bytes or skipping UTF-8 panic instead of `.expect(...)` at `observe.rs:196,214`).
  - Walk contiguous readable mappings in `path_bytes` (`dispatch.rs:1186`, matching `code_for`) so valid pathnames straddling adjacent mappings do not panic.
- **Syscall I/O, loader, signal frames, heap hooks, DSO mmaps, JIT cache, and reactor argument checks:**
  - Loop on `EINTR` and short writes in `virtual_file` (`dispatch.rs:2484-2504`), `written` (`2508-2538`), `ftruncate` (`2128-2129`), and `fsync`/`fdatasync` (`2141-2142`).
  - Guard `loader::Elf::open` against files shorter than an ELF header (`loader.rs:47`), validate the 1 MiB `argv`/`envp` stack budget *before* writing onto the guest stack (`loader.rs:204-244`), return `-ENOEXEC` instead of panicking on NUL bytes inside `#!` shebang lines (`process.rs:202`), and use checked subtraction in signal frame construction (`signal.rs:472-475`, delivering fatal `SIGSEGV` on stack underflow).
  - Add `reallocarray`, `valloc`, and `pvalloc` to `swolesim/heap.rs:20` (matching `sites::ENTRIES` and `preload.rs`) so reallocating/freeing through them cannot desynchronize `live_map` (`heap.rs:109`).
  - Cache/reuse mapped ELF files in `swolesim/symbols.rs:50` (sharing one mapping across `syms.note_map`, `heap.note_map`, and `observe.note_map` at `dispatch.rs:2663-2667`) instead of leaking three permanent `libc::mmap`s per DSO.
  - On JIT code-cache exhaustion (`jit.rs:578`), flush and retranslate using the existing `jit.flush` (`jit.rs:589`) rather than panicking, keeping counts deterministic.
  - Return Linux error codes on invalid guest reactor arguments (`-EINVAL` on malformed `cmsg_len` at `udp.rs:134-137`, and `sq_dropped` / `-EINVAL` on out-of-range SQE index at `uring.rs:421`) while leaving fail-loud checks on unsupported cmsg kinds, TCP listen-queue overflow (`inet.rs:251-259`, where Linux drops SYNs rather than returning `EAGAIN`), and unsupported `io_uring_register` opcodes intact.
- **Tests:** Add unit and integration tests covering `brk(u64::MAX)`, zero-length `mprotect`/`madvise`/`munmap`, unmapped/read-only pointers to `clock_gettime`/`getrandom`/`nanosleep`/`rt_sigprocmask`, `getenv(NULL)`, cross-mapping pathnames, `reallocarray` allocation tracking, JIT cache flush repeatability, and malformed `cmsg_len`/SQE index, and verify existing `sim` repeatability tests stay bit-for-bit unchanged.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [swolesim-stdio-nonblock](/quest/m2/swolesim-stdio-nonblock.md) - touches `swolesim/dispatch.rs`
- [dedup-object-and-gate-elf-deps](/quest/m2/dedup-object-and-gate-elf-deps.md) - touches `swolesim/symbols.rs`
