# [M] Spike Apple Silicon macOS SwoleSim feasibility

## Goal

Run a measured feasibility spike on a real Apple Silicon macOS host (`aarch64-apple-darwin`) proving whether `crates/swolesim/src/aarch64/` can execute Rust benchmark binaries deterministically on macOS, settling the open Mach-O/dyld shared-cache placement, `MAP_JIT` W^X code-cache, 16 KiB page-size, `x18` platform-register, pthread TLS, and `libSystem` allocator-hook design risks documented in [docs/sim-aarch64.md](/docs/sim-aarch64.md), and recording a quantitative go/no-go verdict in `docs/sim-apple-silicon.md` (with the throwaway prototype archived on a `spike/swolesim-apple-silicon` tag and absent from `main`).

Non-goals: shipping production `swole sim` or `swole inspect` on macOS; changing `SWOLE_PROTOCOL`, `#[bench]`, or Linux x86-64/AArch64 fingerprints; writing a second ARM64 instruction decoder or translator separate from `crates/swolesim/src/aarch64/`; supporting Rosetta or x86-64 macOS.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after long-term vision backlog audit):

- ✅ Plan a measured Apple Silicon `SwoleSim` spike in `m3` before funding production Mach-O loader and enablement quests (rejected: planning the full Apple Silicon epic upfront before measuring dyld shared-cache placement and `MAP_JIT` on real hardware; deferring Apple Silicon `SwoleSim` indefinitely).

Implementation steps:

1. **Prototype OS adapter reusing `crates/swolesim/src/aarch64/` on `aarch64-apple-darwin`:**
   - Validate Mach-O `LC_SEGMENT_64` loading, chained fixups / dyld launch vs. private Mach-O loading, and deterministic address placement (including how the dyld shared cache interacts with fixed addresses and whether ASLR or dyld cache layout leaks into `D1mr`/`I1mr` across runs or OS updates).
   - Exercise `MAP_JIT` code-cache allocation with serialized `pthread_jit_write_protect_np` W^X write windows and `sys_icache_invalidate` / `dc cvau; dsb; ic ivau; dsb; isb` maintenance on 16 KiB pages, verifying zero RWX mappings and measuring write-window transition cost.
   - Verify `x18` (Apple's reserved platform register) is never clobbered by the shared translator or trampoline (`crates/swolesim/src/aarch64/trampoline.rs` / `emit.rs`) and check guest pthread TLS (`TPIDRRO_EL0` / `pthread_self`) and `libSystem` malloc-zone allocator interposition boundaries.
   - Measure what a 16 KiB page-size abstraction requires across `crates/swolesim/src/mem.rs` and `aarch64/` (currently hardcoded to 4 KiB).

2. **Measure speed, fidelity, and repeatability on real workloads:**
   - Run the prototype on real `aarch64-apple-darwin` Rust benchmarks (`swole` fixture, `moq-dev/moq` `moq-net`, and `kixel-ai/rind` `sha2` or equivalent) comparing native wall time vs. translated execution and checking instruction/branch/allocation parity.
   - Test bit-exact repeatability across repeated runs, ASLR, and short vs. long checkout paths; identify every macOS input that must be pinned or fingerprinted (dyld shared-cache UUID, `libSystem` version, CPU features / `hw.optional.*`, `mach_absolute_time`, `arc4random` / `getentropy`, Mach traps / BSD syscalls).

3. **Record verdict and archive throwaway code:**
   - Write `docs/sim-apple-silicon.md` following the structure of [docs/sim-aarch64.md](/docs/sim-aarch64.md) and [docs/sim-backends.md](/docs/sim-backends.md): setup, measurements, repeatability table, architectural findings (dyld/Mach-O, `MAP_JIT`, 16 KiB pages, `x18`, TLS, heap hooks, syscalls/Mach traps), explicit fail-closed boundaries, clear go/no-go verdict, and—if go—the concrete independently landable production quest split (`swolesim-apple-loader`, `swolesim-apple-integration`, etc.).
   - Archive the throwaway prototype on tag `spike/swolesim-apple-silicon` and remove it from the mergeable tree so `main` stays clean; verify `nix develop --command quest gate just ci` (on Linux and macOS).

## Hosts

- macos
- aarch64

## Related

- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - shapes `crates/swolesim/src/aarch64/` code-cache and execution model
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - separates OS-independent `aarch64` core from Linux runtime
