# [M] Add block chaining, mode-0 uninstrumented execution, and zero-reprotect code cache to AArch64 SwoleSim

## Goal

Close the architectural performance gap between AArch64 SwoleSim ([#603](https://github.com/kixel-ai/swole/pull/603), [#611](https://github.com/kixel-ai/swole/pull/611)) and x86-64 SwoleSim—eliminating per-block full-state trampoline round-trips, full 256 MiB `mprotect` on every translated block, and instrumented setup execution—while preserving bit-exact AArch64 `sim` counts, traces, and `azure-arm.txt` parity.

Non-goals: Apple Silicon macOS `MAP_JIT`/Mach-O support; changing AArch64 guest ISA policy; changing `estimated cycles` or `EVENTS` definitions.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Plan an `m3` `[M]` quest gated on an upfront `azure-arm` timing breakdown on `moq-dev/moq` and `kixel-ai/rind` to add block chaining, `mode == 0` uninstrumented execution, and eliminate the 256 MiB per-block `mprotect` round-trip in AArch64 SwoleSim (rejected: fixing only `mprotect` now in `m2`; deferring indefinitely).

Updated 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Fold six additional measured AArch64 hot-path fixes into this quest: hardware page-guarded `ENV`/`environ` for truly trace-free `mode == 0` (matching [swolesim-zero-trace-mode0-and-env-guard](/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md)), flag-free `blocks_left` replacing per-block `mrs`/`msr nzcv`, compact `mov_imm`, removing per-block double ELF symbol parse/demangle in `try_translate`, eliminating double decoding + triple-pass `O(N²)` layout relaxation + redundant `protect_code` + per-block `mrs ctr_el0`, and preserving SMC `active.written` immediate-exit under block chaining (rejected: splitting AArch64 codegen cleanup into a second follow-up pass over the same files).

Implementation steps:

1. **Step 1 — Baseline measurement on `azure-arm`:**
   - Measure `swole sim` wall time, translated-block count, and exit/flush counts on `moq-dev/moq` (`moq-net`, `moq-json`) and `kixel-ai/rind` (`sha2`, `aes_gcm`) on `azure-arm` (`aarch64-unknown-linux-gnu`) to establish the baseline and record ≥ 5 alternating before/after speedups in the PR `## Validation` (and `docs/sim-backends.md` if warranted).

2. **Eliminate full 256 MiB `mprotect` per translated block and cache `CTR_EL0` (`crates/swolesim/src/aarch64/cache.rs`):**
   - Replace `CodeCache::write`'s `mprotect(base, 256 MiB, RW)` + `mprotect(base, 256 MiB, RX)` round-trip (`aarch64/cache.rs:75-83`) with either:
     - dual-mapped `MAP_SHARED` RW + RX memfd aliases (matching x86-64 `crates/swolesim/src/mem.rs`'s `code()` mapping, with explicit `ic ivau`/`dc cvau` icache flush on the RX alias), **AND** update `Dbt::forked()` (`dispatch/mod.rs:988-991`) to give every forked child fresh unshared aliases (`unshare`, matching x86-64) with a concurrent parent/child fork test proving a child's flush/retranslation cannot overwrite code the parent is still executing; or
     - a private anonymous mapping with page-granular `mprotect` transitions only over the pages written by the new block (preserving fork COW isolation automatically).
   - Cache `CTR_EL0` line sizes once (`OnceLock`) instead of executing `mrs ctr_el0` on every `flush_icache` call (`aarch64/cache.rs:158`).
   - Keep the W^X invariant intact (no RWX mappings).

3. **Decouple AArch64 control-flow and fault recovery from the trace buffer (`crates/swolesim/src/aarch64/linux/jit.rs`, `dispatch/arm.rs`):**
   - Before making `mode == 0` trace-free, eliminate both places where AArch64 dispatch currently reads from the trace buffer:
     - Give each conditional branch direction (`Exit::Conditional`, `Exit::Compare`, `Exit::Test`) its own exit id (or direct taken/fallthrough target) instead of reading the branch outcome from `s.trace[n - 1]` (`dispatch/arm.rs:210-214`).
     - Recover guest faults from per-instruction `Point` metadata (matching x86-64's `jit.point(pc)`) instead of replaying `s.trace` through `fault_prefix` (`dispatch/arm.rs:133-141`, `aarch64/linux/jit.rs:46-104`).
   - Split AArch64 `Jit` into `[mode; 2]` block tables/caches (matching x86-64 `blocks[mode]`).
   - Reuse the hardware `PROT_NONE` page-guarding design from [swolesim-zero-trace-mode0-and-env-guard](/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md) (if its Step-1 gate clears it; otherwise keep minimal mode-0 observation) so `mode == 0` emits **zero** trace writes, **zero** memory-access instrumentation, and **zero** `BlockInfo`/`Event` construction, switching cleanly to `mode == 1` on `START_INSTRUMENTATION` / `STOP_INSTRUMENTATION`.
   - Add `mode == 0` vs native differential architectural-state tests, a test proving a direct `environ` or `ENV` read during setup in `mode == 0` is fingerprinted, a test proving a guest `SIGSEGV` handler runs cleanly in trace-free `mode == 0`, and a test verifying RWX code-page invalidation flushes both modes cleanly.

4. **Eliminate translation-time waste and per-block `mrs`/`msr nzcv` (`crates/swolesim/src/aarch64/mod.rs`, `emit.rs`, `dispatch/arm.rs`):**
   - Remove the unconditional `self.syms.resolve(&self.mem, pc)` call from `try_translate` (`dispatch/arm.rs:51`), resolving the function name lazily **only** on decode error — eliminating double ELF symbol parsing and double `rustc_demangle` allocation on every translated block (including `mode == 0`).
   - Eliminate double instruction decoding (`decode_one` followed by `decode_function` over the same bytes in `aarch64/mod.rs:1220-1260`), replace the 3-pass `O(N²)` layout relaxation (`for _ in 0..64` with `.position()`/`.rposition()` scans) with a single/two-pass direct-indexed emitter writing bytes directly without intermediate `Vec<u32>`→`Vec<u8>` copying, and skip `mem.protect_code(pc, end)` (`dispatch/arm.rs:59`) when `writable == false`.
   - Emit minimal-width immediates in `mov_imm` (`aarch64/emit.rs:125`) instead of always emitting 4 instructions (`movz` + 3× `movk`) for constants like `0`, `1`, `exit_id`, and 32-bit `event` IDs (retaining fixed 2-word width only where `rebase_metadata` patches a 32-bit event ID).
   - Replace `trace_prefix`'s `cmp` + `b.ls` + `mrs nzcv`/`msr nzcv` (`aarch64/emit.rs:171-203`, 22 instructions/block) with a flag-free `sub x16, x16, #1; cbz x16, flush` countdown on `blocks_left` (eliminating `mrs`/`msr nzcv` from every AArch64 block AND enforcing thread turn fairness across chained blocks) and batch `TRACE_PTR` offset updates within a block.

5. **Add direct block chaining and inline indirect-branch dispatch (`crates/swolesim/src/dispatch/arm.rs`, `aarch64/`):**
   - Patch direct branch exits (`B`, `B.cond`, `CBZ`, `TBZ`, `BL`, fallthrough) in translated code to jump directly to already-translated target blocks in the same mode, instead of saving/restoring all 31 GPRs + 32 Q registers + NZCV/FPCR/FPSR and linearly scanning `block.exits` in Rust on every basic block (`dispatch/arm.rs:54-220`).
   - Add a fast indirect-branch lookup table (matching x86-64's table lookup for `RET`/`BR`/`BLR`), index `block.exits` directly by `exit_id` instead of linear `.find()`, and remove the redundant `GUEST_X30` store on `BLR xN` (`aarch64/mod.rs` vs `dispatch/arm.rs:170-185`).
   - Preserve exact fault recovery, signal delivery at block boundaries, hook interception (`heap.hooks` / `observe.hooks`), thread turn fairness (`blocks_left`), **atomic alignment and shared-memory refusal (`block.atomic` checking natural alignment and `VmaFlags::SHARED` with TBI masking at `dispatch/arm.rs:107-122` — never directly chain into a block with `block.atomic.is_some()` so unaligned LSE atomics and atomic/exclusive access to `MAP_SHARED` memory always fail closed)**, and SMC write-protection immediate-exit (`active.written` sets `blocks_left = 1` so chained blocks exit immediately after the storing block to flush translations).

6. **Verify:**
   - Prove bit-exact equality of all counts, traces, and `azure-arm.txt` before and after on `azure-arm`, pass all differential oracle/fault/fuzzer tests (`nix develop --command quest gate just ci`), and re-measure `moq` and `rind` turnaround on `azure-arm` (≥ 5 alternating A/B trials).

## Hosts

- linux
- aarch64

## Waiting

- Maintainer: paused per the 2027-01-01 audit decision while [#637](https://github.com/kixel-ai/swole/pull/637) (`quest/m4/` Rattle/snek rewrite) is settled—run this Rust AArch64 block-chaining/fast-path rewrite before porting, or fold the design directly into `m4` and drop this Rust quest?
  - Fold into `m4` and drop after `#637` lands (Recommended) - avoids rewriting Rust AArch64 codegen twice if `rattle-swolesim-arm64-translator` proceeds immediately
  - Unpause and run in Rust before `m4` - closes the AArch64 Rust turnaround gap before porting

## Required

- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - splits `aarch64/mod.rs` and `dispatch`/`signal` arch modules cleanly before modifying codegen and dispatch
- [swolesim-zero-trace-mode0-and-env-guard](/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md) - settles and proves the hardware page-guarded `ENV`/`environ` design reused for AArch64 `mode == 0`
