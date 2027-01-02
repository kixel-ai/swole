# [M] Cut over SwoleSim execution substrate to Rattle + audited C11/GAS [foreign] runtime

## Goal

Eliminate all remaining hand-written Rust from `crates/swolesim` (`state.rs`, `x86_state.rs`, `aarch64/trampoline.rs`, `aarch64/cache.rs`, `aarch64/linux/{mod,jit,state,signal,delivery}.rs`, `signal.rs`, `dispatch/{mod,arm,mem,syscall}.rs` host bridges, `loader.rs` mapper, `thread.rs`, `process.rs`, `implementation.rs`, plus the temporary Wave 2 host adapters for `fds`/`path`/`vfile`/`uring`) by moving the dispatcher and worker orchestration into native Rattle (`rattle/swolesim`) backed by a minimal audited C11 + GAS assembly `[foreign]` substrate (`swolesim_rt`), while keeping `crates/swolesim` published to crates.io via `snek rs materialize`.

Non-goals: pulling JIT `PROT_EXEC`, `rt_sigaction(SA_SIGINFO)`/`ucontext_t`, `FSGSBASE`/`XSAVE`, or guest `fork()` into Rattle's pure single-process memory model (these stay strictly confined inside the small audited `[foreign]` C11+GAS runtime with explicit `axioms`); adding Apple Silicon macOS SwoleSim support (recorded as a production no-go in [docs/sim-apple-silicon.md](/docs/sim-apple-silicon.md)); changing `swolesim`'s JSON `Request`/`Report` protocol or guest counts.

## Plan

1. **Minimal audited C11 + GAS assembly `[foreign]` runtime (`rattle/swolesim/foreign/swolesim_rt/`):**
   - Consolidate only the irreducible hardware/kernel primitives into ~1–1.5k LOC of portable **C11** (not C23, for compatibility with standard Linux GCC 9+ / Clang `cc` toolchains, zero external C libraries) + GAS assembly with explicit contracts and `axioms`:
     - x86-64 trampoline (`swolesim_enter`/`host`/`resume`/`fault`/`run`/`stop`, `rdgsbase`/`wrgsbase`/`rdfsbase`/`wrfsbase`, `xsave64`/`xrstor64`, `__cpuid_count`/`_xgetbv`).
     - AArch64 trampoline (`swolesim_aarch64_run`/`exit` via `x28`, `dc cvau`/`ic ivau`/`dsb ish`/`isb` icache flush).
     - Signal/fault runtime (`sigaltstack`, raw `SYS_rt_sigaction` with `swolesim_restore`, `ucontext_t` register/PC read-modify, SMC write-fault recovery, race-free `swolesim_wait` interruptible syscall stub).
     - Guest virtual-memory & lifecycle primitives (`memfd_create` + dual-mapped `MAP_FIXED_NOREPLACE` W^X code cache on x86-64, `mprotect` W^X on AArch64, guest ELF `mmap(..., !PROT_EXEC)` placement, `fork`/`execve`/`wait4`/`waitid`/futex ticket-lock/raw host syscall forwarder, `SYS_capset`, and host `memfd`/`readlink`/`OwnedFd` adapters for `swolesim_kernel`).
2. **Native Rattle dispatcher (`rattle/swolesim`):**
   - Orchestrate guest loading, block translation/caching, dispatch loop, Valgrind/SwoleSim client-request handling, fault/signal delivery, virtual-kernel dispatch, and JSON `Request`/`Report` parsing/emission (via `rattle/swole_protocol`) in native Rattle composing `swolesim_sim`, `swolesim_elf`, `swolesim_kernel`, `swolesim_x86`, and `swolesim_arm64`.
   - Delete `libc`, `memmap2`, and `serde`/`serde_json` from `crates/swolesim/Cargo.toml` and materialize `crates/swolesim` via `snek rs materialize` (compiling the single C11+GAS unit with standard Linux `cc` for `cargo install --locked` source builds, while prebuilt native Rattle `cargo binstall` binaries require no C compiler).
3. **Make setup trace-free and state switches cheap** (designs: [mode-0 page guard](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md) steps 1-3 and 5, [x86-64 JIT and `Sim`](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-x86-jit-and-sim-physics.md) step 3, [AArch64 fast path](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/aarch64-swolesim-fast-path.md) step 2), after the plain cutover matches every count:
   - Build the page guard only if [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) measured trace-free setup as a go. If it no longer pays here, delete the option from both translators rather than leave it off.
   - Guard unread `ENV` slots and the initial `environ` pages with `PROT_NONE` during `mode == 0`, record the first access from its faulting span, and turn on both translators' trace-free option, and only then drop the `mode == 0` `observe.accesses()` walk. Cover `ld.so` startup, `getenv`, `argv`/`auxv` sharing a page with `environ`, guest syscalls that touch a guarded page, `mprotect`/`munmap`/`mremap` on it, threads and `fork()`, as the design lists.
   - Port the AArch64 code cache with the page-sized protection changes [rattle-swolesim-arm64-translator](/quest/m4/rattle-swolesim-arm64-translator.md) made. Never map code writable and executable at once, and prove that a forked child cannot overwrite code its parent is running.
   - Measure `xsaveopt64`/`xsavec64` for x86-64 state switches, converting to the standard layout only for signal frames.
4. **Verify:**
   - Prove `mode == 0` against the native architectural-state oracles on both architectures, and that a setup read of `environ` or an `ENV` slot is fingerprinted exactly as before.
   - Pass the full x86-64 and AArch64 differential native architectural-state + PMU oracles, arbitrary-encoding & loader/syscall fuzz suites, `EINTR`/concurrent-`fork()`/memory-bounds tests, `moq-dev/moq` and `kixel-ai/rind` bit-exact parity & shared ≤ 5% cumulative speed check (against the single pinned pre-`m4` Rust baseline commit in [quest/m4/README.md](/quest/m4/README.md)), `snek prove --check`, `snek rs verify-package`, a `cargo install --locked` test of the packaged crate with standard Linux `cc` (verifying `.crate` size < `10 MiB`), and `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64 - native x86-64 SwoleSim runtime, oracle, `cargo install` C11 check, and `snek prove`
- aarch64 - native ARM64 SwoleSim runtime, oracle, and `azure-arm` parity

## Waiting

- kixel-ai/snek: hosted `mir2llvm` `[foreign]` linking ([kixel-ai/snek#869](https://github.com/kixel-ai/snek/issues/869) / PR `#918`) and `[foreign]`-backed `snek rs materialize` ([kixel-ai/snek#941](https://github.com/kixel-ai/snek/issues/941)) landed and pinned in `snek.toml`

## Required

- [rattle-protocol-fingerprint-and-cli](/quest/m4/rattle-protocol-fingerprint-and-cli.md) - shared proven JSON parser/emitter for SwoleSim `Request`/`Report`
- [rattle-swolesim-sim-and-elf](/quest/m4/rattle-swolesim-sim-and-elf.md) - pure simulator, ELF/DWARF, and heap/observation cores
- [rattle-swolesim-virtual-kernel](/quest/m4/rattle-swolesim-virtual-kernel.md) - pure virtual kernel, VMA ledger, and reactor cores
- [rattle-swolesim-arm64-translator](/quest/m4/rattle-swolesim-arm64-translator.md) - pure AArch64 translator core
- [rattle-swolesim-x86-translator](/quest/m4/rattle-swolesim-x86-translator.md) - pure x86-64 translator core
