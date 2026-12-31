# [M] Add AArch64 Linux ELF loader, syscall dispatcher, and allocator hooks

## Goal

Implement the Linux-specific AArch64 runtime layer in `crates/swolesim`: `EM_AARCH64` ELF64 loading, deterministic `TPIDR_EL0` guest TLS and initial stack synthesis, ARM64 Linux syscall interception and pinned `MRS` handling, and AAPCS64 heap allocator hooks, keeping the OS layer cleanly isolated from the shared ARM64 translator core.

Non-goals: Apple Silicon Mach-O/dyld loading, widening `cargo-swole`'s `sim`/`inspect` CLI gates, or emulating general Linux subsystems outside Rust benchmarks and `moq`'s existing reactor.

## Plan

Follows the Linux ABI boundary in [docs/sim-aarch64.md](/docs/sim-aarch64.md):

1. **ELF64 loader and guest startup:**
   - Support `EM_AARCH64` `ET_EXEC` and `ET_DYN` images with fixed `PT_LOAD` placement and guest dynamic-linker (`PT_INTERP`) launch (letting the guest loader apply its own AArch64 relocations).
   - Synthesize the deterministic initial stack, `AT_PLATFORM`, `AT_HWCAP`, `AT_HWCAP2`, `AT_RANDOM`, and fixed-address mappings, and initialize deterministic guest `TPIDR_EL0` TLS. Refuse unsupported host page sizes fail-closed if the page-size mapping path is not proved for them.
2. **ARM64 Linux syscall dispatcher and `MRS` pinning:**
   - Intercept `SVC` using the ARM64 Linux syscall ABI (`x8` syscall number, `x0`–`x5` args, `x0` return) for `getrandom`, `clock_gettime`, `mmap`, `brk`, file/env observation hooks, and the existing Tokio/`io_uring`/loopback/GStreamer reactor syscalls.
   - Pin or fail-closed on CPU/timer/random `MRS` instructions (`CNTVCT_EL0`, `RNDR`, `RNDRRS`, `CTR_EL0`, `DCZID_EL0`, CPU ID registers). Never allow an unimplemented `SVC` or `MRS` to fall through to the host kernel.
3. **AAPCS64 allocator hooks and ARM64 signal delivery:**
   - Add an AArch64 path in `Heap::enter` and `Heap::returned` using `x30` (return address) and `x0`–`x2` (arguments/results) without mutating `sp` or corrupting caller-saved/callee-saved state, preserving the measured live allocation map across setup and measured windows.
   - Implement ARM64 guest signal frame recovery and `rt_sigreturn` handling in the dispatcher/undo path so translated faults (`SIGSEGV`, `SIGILL`, `SIGTRAP`) restore exact architectural guest state (`x0`–`x30`, `sp`, `pc`, `pstate`).
4. **Verification:** Loader, syscall refusal, `MRS` pinning, signal-frame recovery, and glibc allocator hook tests on `aarch64-unknown-linux-gnu`; `just ci` passes on `aarch64` and `x86_64` Linux.

## Required

- [core](/quest/m3/swolesim-aarch64/core.md) - provides the shared ARM64 decoder, relocation, trace, and client-request core

## Hosts

- linux
- aarch64
