# [M] Build AArch64 SwoleSim translator core with register-preservation proof

## Goal

Implement the OS-independent AArch64 binary translator core in `crates/swolesim`—decoder, PC-relative relocation, register-preserving trace instrumentation, I-cache maintenance, exclusive atomics, ARM64 shadow call stack, and client-request decoding—after first proving a general register-preserving instrumentation sequence on real compiled ARM64 code without a red zone or reserved guest register.

Non-goals: ELF/Mach-O loading, Linux syscall emulation, guest TLS setup, or enabling `swole sim` on ARM64 (owned by sibling quests in `/quest/m3/swolesim-aarch64/`).

## Plan

Follows the architecture in [docs/sim-aarch64.md](/docs/sim-aarch64.md) and addresses the `#565` spike's main unproved risk (its prototype reserved `x16`, which production code cannot do):

1. **Step 1 — Register-preservation instrumentation proof (gate before full translator wiring):**
   - Design and implement one concrete ARM64 instrumentation sequence that preserves all guest registers (`x0`–`x30`, `sp`, NZCV, SIMD/FP `v0`–`v31`, and `TPIDR_EL0`), never touches `x18` (keeping compatibility with Apple Silicon's platform register), and never spills below `sp` (AArch64 has no red zone).
   - Prove the sequence via native-vs-translated execution tests over flag-sensitive, register-pressure-heavy, stack-adjacent, and `LDAXR`/`STLXR` exclusive-atomic retry-loop ARM64 code (ensuring trace stores never clear the local monitor or cause nondeterministic retries) before building out the remaining instruction families. If the chosen sequence fails any of these checks, stop and redesign the instrumentation sequence before proceeding to Step 2.
2. **Decoder, relocation, and fail-closed boundaries:**
   - Implement a fixed-width 4-byte ARM64 decoder covering the instruction families used by Rust, Tokio, `io_uring`, and the supported GStreamer scanner: direct/link/conditional branches (`B`, `BL`, `B.cond`, `CBZ`/`CBNZ`, `TBZ`/`TBNZ`), indirect branches/calls (`BR`, `BLR`, `RET`), `ADR`/`ADRP` and PC-relative literal loads (with absolute materialization when translated blocks exceed immediate range), integer/NEON load/store and ALU forms, exclusive atomics (`LDAXR`/`STLXR` preserving local monitor semantics) and LSE atomics (`CAS`, `SWP`, `LDADD` and siblings used by Rust's `aarch64-unknown-linux-gnu` outline atomics when `AT_HWCAP` advertises LSE), `SVC`, and system-register `MRS`/`MSR` hooks.
   - Refuse unsupported encodings and SVE/SME vector state fail-closed, naming the guest function.
3. **Trace, cache, I-cache flush, shadow stack, and client requests:**
   - Emit `BlockInfo` records compatible with the shared trace/cache simulator (`sim.rs`), add ARM64 `x30`/`sp` shadow call-stack matching, decode the ARM64 harness client-request sequence (`ror x12` magic with `x4` arg pointer and `x3` result), and perform `dc cvau`/`dsb`/`ic ivau`/`dsb`/`isb` I-cache maintenance on every code-cache emit (abstracting page size rather than hard-coding 4 KiB).
4. **Verification:** Unit and property tests for every relocation family, register/flag preservation, exclusive atomics, and fail-closed decode refusals; run `just ci` on `aarch64` Linux and x86_64 Linux.

## Hosts

- linux
- aarch64
