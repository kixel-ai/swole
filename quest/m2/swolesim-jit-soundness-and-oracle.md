# [M] Fix x86-64 SwoleSim JIT translation bugs and expand oracle/fuzz proofs

## Goal

Fix all verified x86-64 instruction-translation, encoding-relocation, and trace-decoding bugs in `crates/swolesim`, consolidate scattered guest-instruction legality checks into a single fail-closed gate, and close the coverage gaps in `oracle.rs`, `fuzz.rs`, and `trace/test.rs` so these bug classes are caught mechanically.

Non-goals: changing the `sim` cycle formula for `REP` string copies (tracked separately in [#582](https://github.com/kixel-ai/swole/issues/582)) or adding AArch64 translation (tracked in [swolesim-aarch64](/quest/m3/swolesim-aarch64/README.md)).

## Plan

1. **Fix `jrcxz`/`jecxz`/`loop*` taken-branch miscompilation (`crates/swolesim/src/jit.rs:1171-1180`):**
   - Stop computing the taken branch target from guest `i.len()`, which breaks when redundant or ignored prefixes (e.g. `0x2e`, `0x40`, `0x66`) are dropped by `iced_x86::Encoder` and causes taken branches to land in the middle of the `0xe9 rel32` displacement.
   - Compute the `rel8 = +2` jump strictly from actual emitted byte offsets (or patch `j`'s `rel8` after encoding).
2. **Fail closed on 16-bit near control flow (`crates/swolesim/src/jit.rs:488-496, 1144-1218`):**
   - Reject 16-bit operand-size near branches and returns (`66 ff d0`/`66 ff e1` `Call_rm16`/`Jmp_rm16`, memory forms `66 ff 10`/`66 ff 20`, `retw`, `retw imm16`) in instruction validation instead of panicking in `Mov_r64_rm64` or silently pushing/popping 8 bytes instead of 2.
3. **Fix `Emit::relocated` upper-bound check (`crates/swolesim/src/jit.rs:171`):**
   - Verify both `address - self.ip()` and `address - (self.ip() + 15)` fit in `i32` (or try-encode and fall back to relocation) so 7-byte RIP-relative instructions near `+2 GiB` never panic `Encoder::encode`.
4. **Fix `enter imm16, 31` entry-count overflow (`crates/swolesim/src/jit.rs:881, 907-913`):**
   - Handle `enter imm16, 31` (62 memory accesses + 3 reserved entries = `65 > MAX_ENTRIES (64)`) cleanly without tripping `debug_assert!(entries <= MAX_ENTRIES)` (either widen `MAX_ENTRIES` / flush budget or fail closed on nested `enter` depth if out of scope).
5. **Close unvirtualized processor-state refusal gaps (`crates/swolesim/src/jit.rs:895-906`):**
   - Add `Fstenv`, `Fsave`, `Xsaveopt`, `Xsaveopt64`, `Xsavec`, and `Xsavec64` alongside `Xsave`/`Fxsave`/`Fnstenv`/`Fnsave` so guest code cannot leak host code-cache FPU `FIP`/`FDP` pointers or unvirtualized XSAVE state.
6. **Clean up string-instruction classification, trace overflow, and constant-return gaps:**
   - `crates/swolesim/src/jit.rs:1244-1269`: classify string instructions by `Code` (`Movsd_m32_m32` / `Cmpsd_m32_m32`, etc.) instead of `Mnemonic::Movsd` + `op0_kind`, fixing SSE2 `movsd m64, xmm` misclassification.
   - `crates/swolesim/src/trace.rs:287`: use `wrapping_add` in `Kind::Masked` decoding (`e[0].wrapping_add((first * size) as u64)`).
   - `crates/swolesim/src/body.rs:68-70`: add `Movapd`, `Movupd`, `Vmovapd`, `Movq`, `Vmovq`, `Movd`, and `Vmovd` to the constant-return allowlist.
7. **Consolidate legality gates & scratch slots in `jit.rs`:**
   - Unify guest-instruction support checks currently split across `translate()`, `plan_with_features()`, `evex_masked()`, and `emit_terminal()` into one pure `validate_instruction(i, info, features) -> Result<(), &'static str>` called by both production translation and fuzz/unit tests, and give unnamed `S0 + N` scratch offsets named constants.
8. **Expand mechanical proofs (`oracle.rs`, `fuzz.rs`, `trace/test.rs`):**
   - `crates/swolesim/src/test/fuzz.rs`: expand `encoded_bytes` to cover `call`, `jmp`, indirect `call`/`jmp`, `jcc`, `jrcxz`/`jecxz`/`loop*` (with redundant/ignored prefixes), `ret imm16`, `rep`, `enter`, `fs:`, and `0x67` address-size forms; verify every emitted `Point` (fixing the 1-to-1 `zip` truncation at `fuzz.rs:452`) and validate decoded branch targets in emitted code.
   - `crates/swolesim/src/test/oracle.rs`: add differential native-vs-translated tests for prefixed `jrcxz`/`loop*`, `0x67` 32-bit address-size operands, `fs:`-relative reads/writes, `Emit::relocated` near `±2 GiB`, AVX-512 `Layout::Compact`/narrowing/high-register (`YMM16..31`) gathers, fault recovery during `call`/`ret`/indirect `jmp`/mid-`REP`, and independent checks of `Dr`/`Dw`/`Bc`/`Bi` counts alongside `Ir`.
   - `crates/swolesim/src/trace/test.rs`: add `Kind::EvexGather`, `Kind::EvexMasked`, and near-`u64::MAX` addresses to `property_kind`.

## Related

- [#582](https://github.com/kixel-ai/swole/issues/582) - `rep movsb` cycle-model cost (separate design decision)

## Hosts

- linux
- x86_64
