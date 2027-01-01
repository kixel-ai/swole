# [M] Add block chaining, mode-0 uninstrumented execution, and zero-reprotect code cache to AArch64 SwoleSim

## Goal

Close the architectural performance gap between AArch64 SwoleSim ([#603](https://github.com/kixel-ai/swole/pull/603), [#611](https://github.com/kixel-ai/swole/pull/611)) and x86-64 SwoleSim—eliminating per-block full-state trampoline round-trips, full 256 MiB `mprotect` on every translated block, and instrumented setup execution—while preserving bit-exact AArch64 `sim` counts, traces, and `azure-arm.txt` parity.

Non-goals: Apple Silicon macOS `MAP_JIT`/Mach-O support; changing AArch64 guest ISA policy (tracked in `/quest/m2/arm64-crypto-sim.md`); changing `estimated cycles` or `EVENTS` definitions.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Plan an `m3` `[M]` quest gated on an upfront `azure-arm` timing breakdown on `moq-dev/moq` and `kixel-ai/rind` to add block chaining, `mode == 0` uninstrumented execution, and eliminate the 256 MiB per-block `mprotect` round-trip in AArch64 SwoleSim (rejected: fixing only `mprotect` now in `m2`; deferring indefinitely).

Implementation steps:

1. **Step 1 — Baseline measurement on `azure-arm`:**
   - Measure `swole sim` wall time, translated-block count, and exit/flush counts on `moq-dev/moq` (`moq-net`, `moq-json`) and `kixel-ai/rind` (`sha2`, `aes_gcm`) on `azure-arm` (`aarch64-unknown-linux-gnu`) to establish the baseline and record before/after speedups in the PR `## Validation` (and `docs/sim-backends.md` if warranted).

2. **Eliminate full 256 MiB `mprotect` per translated block (`crates/swolesim/src/aarch64/cache.rs`):**
   - Replace `CodeCache::write`'s `mprotect(base, 256 MiB, RW)` + `mprotect(base, 256 MiB, RX)` round-trip (`aarch64/cache.rs:75-83`) with either:
     - dual-mapped `MAP_SHARED` RW + RX memfd aliases (matching x86-64 `crates/swolesim/src/mem.rs`'s `code()` mapping, with explicit `ic ivau`/`dc cvau` icache flush on the RX alias), **AND** update `Dbt::forked()` (`dispatch/mod.rs:988-991`) to give every forked child fresh unshared aliases (`unshare`, matching x86-64) with a concurrent parent/child fork test proving a child's flush/retranslation cannot overwrite code the parent is still executing; or
     - a private anonymous mapping with page-granular `mprotect` transitions only over the pages written by the new block (preserving fork COW isolation automatically).
   - Keep the W^X invariant intact (no RWX mappings).

3. **Add dual-mode (`mode == 0` uninstrumented / `mode == 1` instrumented) translation:**
   - Split AArch64 `Jit` (`crates/swolesim/src/aarch64/linux/jit.rs`) into `[mode; 2]` block tables/caches (matching x86-64 `blocks[mode]`). As on x86-64 (`jit.rs:1028`, `dispatch/mod.rs:704-706`), **mode 0 must keep memory-access tracing and `observe.accesses()`** so direct `environ` or saved-pointer reads during setup are still fingerprinted; mode 0 skips only branch/stack trace events and `sim.process`, switching cleanly to mode 1 on `START_INSTRUMENTATION` / `STOP_INSTRUMENTATION`.
   - Add `mode == 0` vs native differential architectural-state tests, a test proving a direct `environ` read during setup in mode 0 is fingerprinted, and a test verifying RWX code-page invalidation flushes both modes cleanly.

4. **Add direct block chaining and inline indirect-branch dispatch:**
   - Patch direct branch exits (`B`, `B.cond`, `CBZ`, `TBZ`, `BL`, fallthrough) in translated code to jump directly to already-translated target blocks in the same mode, bounding turns via a lightweight per-block budget/trace-buffer check instead of saving/restoring all 31 GPRs + 32 Q registers + NZCV/FPCR/FPSR and searching `block.exits` linearly in Rust on every basic block (`crates/swolesim/src/dispatch/arm.rs:54-200`).
   - Add a fast indirect-branch lookup table (matching x86-64's table lookup for `RET`/`BR`/`BLR`) and remove the redundant `GUEST_X30` store on `BLR xN` (`aarch64/mod.rs:1734-1741` vs `dispatch/arm.rs:170-173`).
   - Preserve exact fault recovery, signal delivery at block boundaries, hook interception (`heap.hooks` / `observe.hooks`), and thread turn fairness (`blocks_left`).

5. **Verify:**
   - Prove bit-exact equality of all counts, traces, and `azure-arm.txt` before and after on `azure-arm`, pass all differential oracle/fault/fuzzer tests (`nix develop --command quest gate just ci`), and re-measure `moq` and `rind` turnaround on `azure-arm`.

## Hosts

- linux
- aarch64

## Required

- [aarch64-translator-and-runtime-soundness](/quest/m2/aarch64-translator-and-runtime-soundness.md) - fixes AArch64 translator correctness bugs before optimizing codegen
- [arm64-crypto-sim](/quest/m2/arm64-crypto-sim.md) - enables hardware Armv8.0 crypto paths on `azure-arm` so Step 1 baselines `rind` `sha2`/`aes_gcm` accurately
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - splits `aarch64/mod.rs` and `dispatch`/`signal` arch modules cleanly before modifying codegen and dispatch
