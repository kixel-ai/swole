# [M] Spike same-ISA aarch64 backend for swolesim (Linux ARM64 and Apple Silicon)

## Goal

Produce a measured prototype and written architecture record (`docs/sim-aarch64.md`) for a same-ISA `aarch64` dynamic binary translator in `crates/swolesim`—reusing `crates/swole/src/lib.rs:1790-1800`'s existing `aarch64` client-request sequence—starting with `aarch64-unknown-linux-gnu` (ELF + Linux syscalls) and scoping macOS Apple Silicon (`Mach-O`, `MAP_JIT`/W^X, `dyld` shared cache, and `pthread` TLS), with measured speed, bit-exact repeatability across ASLR/runs, and a concrete split of production quests (or a documented no-go).

Non-goals: shipping production `aarch64` `swole sim` in this spike PR, changing x86-64 `sim` fingerprints or `SWOLE_PROTOCOL`, or emulating x86-64 binaries on ARM64 (same-ISA only).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ spike a same-ISA `aarch64` `swolesim` backend so deterministic `swole sim` and `swole inspect` can expand beyond x86-64 Linux to `aarch64` Linux (`azure-arm`) and Apple Silicon macOS (rejected: restricting `sim`/`inspect` permanently to x86-64 Linux; deferring all `aarch64` simulation work).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ move to `m3` so this long-horizon cross-architecture spike runs after `m2`'s `v0.5.0` release, live fixes, soundness proofs, and near-term `aarch64` Linux `bench` parity (rejected: keeping in `m2`).

1. **Build a throwaway `aarch64-unknown-linux-gnu` same-ISA translator prototype (archived on a `spike/swolesim-aarch64` tag):**
   - Reuse `crates/swolesim`'s architecture-independent cache/branch/shadow-stack simulator (`sim.rs`, `trace.rs`, `heap.rs`, `inputs.rs`) and fixed-address ELF64 loader (`loader.rs`, adapted for `EM_AARCH64` relocations and `TPIDR_EL0` TLS).
   - Implement a minimal fixed-width 32-bit ARM64 block translator covering `swole`'s `fixture` benchmark and a real crypto/codec kernel (`rind` SHA-256 or `moq-net` varint):
     - PC-relative instruction relocation (`adr`/`adrp`, literal loads `ldr`, branches `b`/`bl`/`cbz`/`tbz`);
     - flag-free instrumentation (preserving `NZCV` and guest stack/red-zone, using a dedicated scratch base register or `TPIDR_EL0` swap strategy);
     - decoding `crates/swole/src/lib.rs:1790-1800`'s `ror x12, ...; orr x10, x10, x10` client request (`SWOLE_BENCH_FN`, `DUMP_STATS_AT`, `SWOLE_SETUP`, etc.);
     - `svc #0` Linux ARM64 syscall interception (`getrandom`, `clock_gettime`, `mmap`/`brk`, `clone` refusal/handling) and `mrs` (`CNTVCT_EL0`, `RNDR`/`RNDRRS`) pinning;
     - libc allocator entry hooks for single-pass heap counting.
2. **Measure speed, fidelity, and repeatability on `aarch64-unknown-linux-gnu`:**
   - Measure wall time (native vs. prototype) and verify bit-exact repeatability across repeated runs, ASLR on/off, and different checkout paths on `swole` fixture, `moq-net` `varint`, and `rind` SHA-256.
   - Verify instruction-count (`Ir`) agreement against hardware `instructions:u` where available (or decoder trace verification).
3. **Scope macOS Apple Silicon feasibility concretely:**
   - Analyze and prototype the key macOS constraints: `MAP_JIT` + `pthread_jit_write_protect_np` code-cache toggles, `dyld` shared cache / Mach-O loading at deterministic addresses (or in-process Mach-O loader vs. `dyld` interaction), `libSystem` allocator hooking, and `x18` platform register reservation.
   - State clearly whether Linux ARM64 and Apple Silicon share one translator core with separate OS loaders or whether macOS needs a distinct execution model.
4. **Record verdict and production breakdown in `docs/sim-aarch64.md`:**
   - Document measurements, risks (SVE/SME, atomics `ldaxr`/`stlxr` exclusive monitors, signals, W^X), decoder/encoder crate choice (or small hand-written ARM64 decoder/emitter), and a clean `[S]`/`[M]` production quest split for Linux ARM64 (and macOS if viable).
   - Keep zero throwaway prototype code on `main`; archive the prototype on a git tag if helpful and run `just ci`.

## Hosts

- linux
- aarch64

## Related

- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - establishes `crates/swolesim`'s crate structure
- [Add differential x86-64 translator oracle and fuzzing for swolesim](/quest/m2/swolesim-differential-oracle-and-fuzzing.md) - establishes the differential oracle pattern to replicate on `aarch64`
- [Enable Linux hardware PMU counters in bench on aarch64 Linux](/quest/m2/bench-aarch64-linux-pmu.md) - provides hardware `instructions:u` oracle on PMU-enabled ARM64 hosts
