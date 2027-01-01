# [S] Fix x86-64 SwoleSim JIT soundness bugs and fuzz/oracle blind spots

## Goal

Close the confirmed UB, prefix-gating, and verification blind-spot bugs in SwoleSim's x86-64 JIT, fuzzer, and differential oracle (`crates/swolesim/src/jit.rs`, `src/test/fuzz.rs`, `src/test/oracle.rs`), enforcing full architectural-state assertions across all x86-64 oracle and fuzz proofs.

Non-goals: replacing `oracle/worker.rs` or rewriting `oracle/pmu.rs` (tracked in `/quest/m3/simplify-x86-oracle-isolation-and-pmu.md`); adding new x86-64 ISA extensions.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Fix the confirmed x86-64 JIT soundness bugs and fuzz/oracle blind spots in `m2` independently of the `m3` oracle-isolation rewrite (rejected: leaving raw-pointer UB or prefix/fuzz blind spots unfixed; deferring to `m3`).

Implementation steps:

1. **Fix `crates/swolesim/src/jit.rs` soundness and legality bugs:**
   - **Remove raw-pointer UB in `Jit::translate` (`jit.rs:1137`):** replace `unsafe { std::slice::from_raw_parts(i.ip() as *const u8, i.len()) }` with `&bytes[(i.ip() - rip) as usize..][..i.len()]`. Add a unit test calling `Jit::translate` with a synthetic unmapped `rip` and non-terminal, non-RIP-relative instructions.
   - **Fix `has_effective_operand_size_16` (`jit.rs:789-798`):** on x86-64, a REX prefix followed by a legacy prefix is ignored by hardware (reset `rex_w = false` on legacy prefix bytes) and a later REX overrides an earlier REX (`rex_w = byte & 8 != 0`, not `|=`). Collapse the redundant `validate_instruction` / `validate_instruction_with_prefix` and `plan_with_features` / `plan_with_features_and_prefix` wrappers into one signature. Add refusal tests for `0x48 0x66` and `0x66 0x48 0x40` 16-bit control-flow encodings.
   - **Complete VEX `k`-register feature gating (`jit.rs:618-621`):** gate all AVX-512BW (`Kmovd`, `Kandq`, `Korq`, `Knotq`, `Kshiftlq`, `Kaddq`, etc.) and AVX-512DQ (`Kmovb`, `Kaddb`, etc.) mask-register instructions consistently rather than only `Mnemonic::Kmovq`.
   - **Tighten relocated fault-point undo range (`jit.rs:1116, 1131-1138`):** ensure `point.undo.regs[0]` only covers PCs after the scratch spill instruction in `relocated(...)`, not before `emit_accesses` / spill.

2. **Close `crates/swolesim/src/test/fuzz.rs` and `oracle.rs` blind spots:**
   - **Fail on invalid emitted code (`fuzz.rs:457, 545`):** replace `if instruction.is_invalid() { break; }` in `assert_emitted_isa_policy` and the emitted-branch bounds check with `assert!(!instruction.is_invalid(), ...)`.
   - **Eliminate 256 MiB per-iteration mmap churn (`fuzz.rs:474`):** reuse a single `MmapMut` translation cache across iterations in fuzz runs instead of mapping and unmapping `state::CODE_SIZE` on every encoding.
   - **Fix `independently_unsupported` drift and test `mode == 0`:** either bring `independently_unsupported` (`fuzz.rs:384-436`) back into sync as a real property invariant (and pass prefix bytes via the unified `plan_with_features`), or delete duplicated copy-paste branches in favor of testing decoder/encoder/fail-closed invariants directly; exercise both `mode == 0` and `mode == 1` in fuzz/oracle tests.
   - **Enforce full architectural-state verification (`AGENTS.md`):** extract one shared `assert_snapshot_eq` helper in `oracle.rs` comparing all 16 GPRs (including `RSP` and `RCX`), `ARCH_FLAGS` (`0xcd5`, including `DF`), vectors, and memory; fix the partial checks in `fuzz.rs:865-888`, `oracle.rs:1872-1881` (`prefixed_counter_branches`), `oracle.rs:1884-1912` (`fs_relative_block`), `oracle.rs:1643-1679`, `1682-1703`, and `2061-2077`; remove the dead `Mov` decode check (`oracle.rs:2002-2004`), duplicate `RFLAGS` assert (`oracle.rs:2013, 2017`), debug `eprintln!` (`oracle.rs:1819`), unused `rsp_after` tuple slot, and duplicate `Rng` implementation.

3. **Verify:** run `nix develop --command quest gate just ci` on x86-64 Linux and confirm full fuzz/oracle passes with zero regressions.

## Hosts

- linux
- x86_64

## Related

- [simplify-x86-oracle-isolation-and-pmu](/quest/m3/simplify-x86-oracle-isolation-and-pmu.md) - subsequent simplification of x86-64 oracle exec isolation and PMU harness
