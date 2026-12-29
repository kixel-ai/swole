# [M] Add differential x86-64 translator oracle and fuzzing for swolesim

## Goal

`crates/swolesim` proves translator, trace-decoder, ELF-loader, signal-undo, and constant-return-classifier soundness mechanically: a seeded differential test suite executes randomized/property-generated x86-64 instruction blocks natively and under SwoleSim and asserts identical architectural state (all 16 GPRs, `RFLAGS`, XMM/YMM, memory) plus `Ir` parity against hardware `instructions:u` where a PMU is available, alongside property/fuzz harnesses over `loader.rs`, `body.rs`, and `trace.rs`.

Non-goals: adding a continuous external fuzzing service, modifying SwoleSim's public report format or fingerprints, or testing non-Rust kernel subsystems outside SwoleSim's boundary.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ build a differential x86-64 translator oracle and property/fuzz harnesses in `crates/swolesim` so silent flag clobbers, RIP-relative relocation bugs, `REP`/gather trace mismatches, and parser panics are caught mechanically instead of producing deterministically wrong counts (rejected: deferring the differential translator oracle; relying only on the existing 46 hand-written unit tests).

1. **Build a seeded differential x86-64 execution oracle in `crates/swolesim`:**
   - Add a `#[cfg(test)]` test harness (with a deterministic seed, overridable via env for extended local fuzz runs) that generates valid x86-64 instruction blocks using `iced-x86`'s encoder across:
     - arithmetic/flag-setting and flag-reading sequences (`add`/`adc`/`sbb`/`cmp`/`cmovcc`/`setcc`/`jcc`), proving SwoleSim's flag-free instrumentation never clobbers `RFLAGS`;
     - RIP-relative loads/stores (both within and beyond `rel32` reach of the code cache, exercising `Emit::relocated` and high-8-bit registers);
     - `REP` string instructions (`movs`, `stos`, `scas`, `cmps`) forward (`DF=0`), backward (`DF=1`), zero-count, and early-exit;
     - SSE/AVX/AVX2 vector ops, AVX2 gathers (`vpgather*`/`vgather*`) with mixed masks/negative indices, and masked loads/stores (`maskmovdqu`, `vmaskmov*`, `vpmaskmov*`);
     - indirect jumps/calls, tail calls, `ret imm16`, self-modifying / W^X code transitions, and faulting instructions (`SIGSEGV`/`SIGFPE`/`SIGILL` undo-point register recovery).
   - Execute each generated sequence both natively in-process (or in a forked child for fault cases) and inside `Dbt`, asserting exact equality of all 16 GPRs, `RFLAGS` (masking non-architectural bits), XMM/YMM registers, and target memory buffers, plus exact instruction-count (`Ir`) agreement against the executed instruction stream (and hardware `perf_event_open` `instructions:u` parity on hosts that expose user-space perf counters).
2. **Add property/fuzz tests for parsers, trace decoding, and constant-return detection:**
   - `crates/swolesim/src/loader.rs`: feed mutated/truncated/malformed ELF64 headers, `PT_LOAD` overlaps, huge `p_memsz`, and bad alignments to `load`—proving clean `Err(...)` refusal with zero panics or host memory corruption.
   - `crates/swolesim/src/trace.rs`: generate random valid `BlockInfo` + `Event` + trace buffers covering `Read`, `Write`, `Rep`, `Gather`, `Masked`, `Cond`, `Indirect`, `Stack`, verifying `trace::walk` consumes exact `Kind::entries()` counts and never reads out of bounds, and checking `Sim::process` totals match `detail` sums.
   - `crates/swolesim/src/body.rs`: generate random leaf-function instruction sequences (stack frames, partial-width register overwrites, RIP-relative RO vs RW loads, segment-prefixed loads, side-effecting stores) and verify `ReturnKind::classify` never misclassifies side-effecting or argument-dependent code as `Empty`/`Constant`.
3. **Keep `just ci` fast and deterministic:**
   - Size the default seeded corpus so the differential and property tests run in a few seconds inside `just test` with zero flakiness, while supporting a larger seed/iteration count locally via an env override for deep sweeps.
   - Run `just ci` in `nix develop`.

## Hosts

- linux
- x86_64

## Related

- [Split crates/swolesim/src/dispatch.rs into focused submodules](/quest/m2/split-swolesim-dispatch.md) - touches `crates/swolesim/src/dispatch*`
- [Add AVX-512 support to swolesim](/quest/m2/swolesim-avx512.md) - extends this differential oracle to EVEX masked and gather/scatter instructions
