# [M] Run AArch64 Linux guests through SwoleSim's shared runtime

## Goal

Run a compiled, dynamically linked AArch64 glibc guest from the fixed ELF entry through the real dynamic linker, allocator and benchmark windows to process exit. Build on the [Linux ABI foundations](https://github.com/kixel-ai/swole/pull/586) and keep CLI enablement and the differential oracle in their own quests.

## Plan

1. Share the production Linux runtime in `crates/swolesim/src`. Move OS plumbing in `mem.rs`, `loader.rs`, `heap.rs`, `observe.rs`, `symbols.rs`, `reactor.rs`, `reactor/*` and `dispatch/*` out of the x86_64-only gate in `lib.rs`. Unify `aarch64/linux/{mem,elf,heap}.rs` with those paths so both backends use the same `Mem`, `Reactor`, `Observations`, `Heap` and `Dbt`. Keep ISA-specific register conventions and signal layouts at the boundary.
2. Translate and dispatch AArch64 blocks on demand with `aarch64::CodeCache` and `trampoline::run`. Resolve PCs and trace metadata across the interpreter, executable and shared libraries. Invalidate translations on `munmap`, `mprotect` and self-modifying code. Route `SVC` (number in `x8`, arguments in `x0`–`x5`, result in `x0`), pinned `MRS`, `ClientRequest`, `BRK`, fault signals and `rt_sigreturn` through the dispatcher. Refuse unsupported requests and unobserved host inputs.
3. Match `dispatch/mod.rs` exactly for `SWOLE_BENCH_FN` and `DUMP_STATS_AT` windows. Preserve live allocations across setup and measured calls, match AAPCS64 allocator returns by `x30` and `sp`, and return `heap.contains(ptr)` for `HEAP_CONTAINS` (`0x5357_0004`).
4. On native `azure-arm`, prove a compiled `aarch64-unknown-linux-gnu` guest runs from `load` through the real `ld-linux-aarch64.so.1`, loads `libc.so.6` via guest `openat` and `mmap`, reaches `main`, tracks real glibc `malloc` and `free`, and calls `exit_group`. Verify the measurement boundaries, `eventfd`, loopback `connect`/`accept`/`read`/`write` through EOF, `io_uring`, `futex` and full guest state across faults and `rt_sigreturn`. Pass `just ci` on aarch64 and x86_64 Linux.

## Required

- [swolesim-zygote-and-lifecycle-safety](/quest/m2/swolesim-zygote-and-lifecycle-safety.md) - reuse the corrected ELF load bias, hook lifetime and fork boundary

## Hosts

- linux
- aarch64
