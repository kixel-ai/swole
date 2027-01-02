# [M] Push x86-64 SwoleSim translation, codegen, and Sim::process toward hardware limits

## Goal

Compute the concrete cycle and bandwidth floors of x86-64 SwoleSim's translation pipeline, `mode == 1` codegen/trampoline, `Sim::process` cache/branch simulator, and guest VMA manager, then iterate empirically behind a Step-1 go/no-go measurement gate—keeping **only** measured, reproducible speedups with 100% bit-exact counts, traces, and full native architectural-state parity.

Current measured baseline (`docs/sim-backends.md`, `docs/sim-cycle-model.md`): ~105–600 MIPS end-to-end instrumented (`bzip2` 21.3× native at ~1.8 ns/trace entry; RSA 115M insns ~110 MIPS), 7.7× host instruction inflation in `mode == 1`, 6.2% trace-buffer utilization (`blocks_left = 2,047` flushes at ~64 KiB of 1 MiB), ~15–20 heap `Encoder::new(64)` allocations per translated block (~700k–1M tiny allocs on `rind`), scattered per-block `Vec` pointer chases in `Sim::process`, and scalar 16-way LL tag scans with 120-byte `copy_within`.

Non-goals: changing `EVENTS`, `BACKEND`, `POLICY`, `estimated cycles`, cache/predictor geometry, or any simulated count; re-attempting the trace-walk micro-opts already measured as no-go/noise (`Sim::enter` skip, deferred `shadow.total`, MRU-2 in `docs/sim-backends.md:608-612`); deleting `next_tsc`'s batch RNG fill (which would shift `next_random` streams); adding a speculative out-of-order cycle model; keeping any optimization that fails a ≥ 5 alternating A/B win check.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` PR #649 review, superseding the earlier 2027-01-01 `quest/README.md` vision-audit bullet that skipped x86-64 translation-speed work):

- ✅ Supersede the 2027-01-01 defer of x86-64 translation-speed work under the physics-limits directive and fund this `[M]` quest behind a Step-1 measurement go/no-go gate, dropping the already-measured no-go `Sim::enter`/deferred-totals/MRU-2 micro-opts and keeping only verified structural wins (rejected: preserving the defer and dropping the quest; re-testing already-rejected trace-walk micro-opts).

Implementation steps:

1. **Step 1 — Pin a repeatable benchmark harness, compute hardware ceilings, and gate each workstream:**
   - Measure `moq-dev/moq` (`moq-json/codec`, `moq-json/table`), `kixel-ai/rind` (`sha2`, `aes_gcm`, `rustls`, RSA 115M), and instrumented `bzip2` across ≥ 5 alternating trials, breaking wall time into: ELF/symbol loading, JIT translation, `mode == 1` translated execution + flushes, and `Sim::process` ns/entry.
   - Compute hardware ceilings (host IPS, bytes/event, L1D/L2 footprint of `Sim` + trace buffer, trampoline cycles/exit). Proceed with each optimization in Steps 2–4 **only** when Step 1 shows its phase is a real limiter, and keep each change **only** if it delivers a reproducible ≥ 5 alternating A/B win without regressing other suites (revert non-wins cleanly).

2. **Zero-allocation translation and single-pass ELF/symbol ingestion (`crates/swolesim/src/jit.rs`, `dispatch/mod.rs`, `symbols.rs`, `heap.rs`, `observe.rs`):**
   - Reuse a single `iced_x86::Encoder` and reusable scratch vectors inside `Jit` instead of allocating a fresh `Encoder::new(64)` (`Vec<u8>`) per emitted instruction (`jit.rs:133-138`) and fresh per-instruction `Vec`s in `plan_with_features` / `emit_accesses` / `emit_entry`.
   - Deduplicate redundant `self.info.info(i)` calls on RIP-relative and indirect branch instructions (`jit.rs:1091, 1342`) and collapse the 3–4 redundant `mem.find(rip)` BTreeMap lookups along `go` → `executable` → `code_for` → `translate` (`dispatch/mod.rs:449-538`).
   - Parse each loaded ELF once per file instead of re-parsing on every `PT_LOAD` segment (`dispatch/mod.rs:552-569`, `symbols.rs:170`, `heap.rs:84-99`, `observe.rs:206-218`), skipping non-`PROT_EXEC` segments for code hooks, deduplicating `observe.library`'s BLAKE3 hash + `object::File::parse` with `Symbolizer`'s image map, and caching `(path, sym_index) -> u32` in `Symbolizer::place` (`symbols.rs:189-209`) so repeated blocks in the same function never re-demangle or re-allocate function names.

3. **Mode-1 codegen, trace-buffer utilization, trampoline, and IBL (`crates/swolesim/src/jit.rs`, `x86_state.rs`, `dispatch/mod.rs`):**
   - **Batched trace writes:** hold `TRACE_PTR` in a borrowed register across a block's entry and consecutive memory accesses (`mov [reg + k*8], ...` + single advance) instead of spilling/reloading `RAX`/`RCX` and loading/incrementing/storing `gs:[TRACE_PTR]` on every individual event.
   - **Higher trace-buffer utilization without weakening `blocks_left`:** keep `blocks_left` strictly as a decrement-by-1 counter (preserving `jrcxz` firing at exact zero, thread turn fairness, and `signal.rs:869`'s `blocks_left = 1` immediate exit on SMC write-traps!). To avoid flushing at 6.2% full (~64 KiB), check `TRACE_PTR` against an L2-sized watermark (e.g., 128–256 KiB) beside `blocks_left` rather than subtracting variable entry counts from `blocks_left`.
   - **Trampoline vector state:** evaluate `xsaveopt64`/`xsavec64` (runtime-detected via CPUID) in `swolesim_enter`/`swolesim_resume` (`x86_state.rs:197-240`), converting compacted state to standard Linux XSAVE format only on rare signal-frame delivery (`signal.rs`), and prove full XMM/YMM/ZMM/MXCSR/x87 architectural-state preservation via the differential oracle.
   - **IBL & inline `rdtsc`:** move the `emit_ibl` cold miss stub out-of-line off 2-uop `jrcxz` (`jit.rs:874`) and benchmark an L1/L2-friendly mixed-hash IBL size (shrinking per-signal `clear_ibl` from 1 MiB). Leave `next_tsc()`'s 16,384-value `next_random` batch fill untouched so RNG draw order and `getrandom`/`rdrand` counts remain bit-exact; emit inline `rdtsc` reads against the existing `TSC` buffer only if Step 1 shows `rdtsc` exits are material.

4. **`Sim::process` structural layout and SIMD cache lookup (`crates/swolesim/src/sim.rs`, `trace.rs`):**
   - Flatten `BlockInfo.lines` into one contiguous `Vec<(u16, u64)>` indexed by `(lines_start, lines_len)` so `Walk::block` never chases a scattered heap allocation per block (`sim.rs:645`).
   - Specialize `Cache<const ASSOC: usize>` (`8` for I1/D1, `16` for LL) with bit-exact SIMD way lookup (AVX2 `vcmpeqq` on x86-64, NEON `vceqq_u64` on AArch64, scalar fallback), verifying bit-exact LRU equivalence with property tests against the reference scalar implementation. (Do **not** re-implement the `Sim::enter` skip, deferred `shadow.total`, or MRU-2 shortcuts already measured as no-go/noise in `docs/sim-backends.md:608-612`.)
   - Fix `Sim::reset_model` (`sim.rs:584-592`) to `.fill(...)` buffers in place instead of allocating/freeing >1 MiB per dump, and clean up `data_slow`'s count-neutral redundant `0..=0` MRU pass when `first == 0 && last.is_none()` (`sim.rs:491-497`).

5. **Eliminate `O(M)` VMA scans and 4 KiB-stepping `mremap` retries (`crates/swolesim/src/mem.rs`, `dispatch/mem.rs`):**
   - Fix `Mem::remove`, `carve`, `discard`, `protect`, `update_flags`, and `ranges` (`mem.rs:195-329`) to seek to the mapping covering `start` (`O(log M + k)`) instead of scanning `self.maps.range(..end)` from address `0`.
   - Fix `dispatch/mem.rs:285-307`'s `mremap` `EEXIST` fallback loop to preserve the **exact same lowest-fit address** (e.g., querying the conflicting host mapping's exact end from `/proc/self/maps`, never stepping exponentially past free pages, which could shift guest addresses and D1 misses).

6. **Verify:**
   - Prove bit-exact equality of every count, trace, and attribution output before and after on `moq` and `rind`, pass full differential architectural-state and PMU oracle tests (`nix develop --command quest gate just ci`), and report ≥ 5 alternating A/B medians and ranges for every kept win in PR `## Validation`.

## Hosts

- linux
- x86_64

## Waiting

- Maintainer: paused per the 2027-01-01 audit decision while [#637](https://github.com/kixel-ai/swole/pull/637) (`quest/m4/` Rattle/snek rewrite) is settled—run this Rust x86-64 JIT/Sim physics rewrite before porting, or fold the design directly into `m4` and drop this Rust quest?
  - Fold into `m4` and drop after `#637` lands (Recommended) - avoids optimizing Rust `iced-x86`/`Sim` code that `m4` replaces with Rattle
  - Unpause and run in Rust before `m4` - validates and ships the x86-64 physics wins in Rust before porting

## Required

- [x86-oracle-full-state-and-pmu-hardening](/quest/m3/x86-oracle-full-state-and-pmu-hardening.md) - adds `K0`, `MXCSR`, and `x87` checks to `oracle::Snapshot` before `xsaveopt64`/`xsavec64` trampoline changes
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - splits `dispatch/mod.rs` and `signal.rs` cleanly before modifying translation and trampoline paths
- [swolesim-zero-trace-mode0-and-env-guard](/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md) - removes `mode == 0` tracing and the duplicate `mode == 1` `trace::walk` first
