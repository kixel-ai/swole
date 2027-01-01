# [M] Expose modern AArch64 ISA extensions (LSE, CRC32, DOTPROD, RDM, SHA3, SHA512) in SwoleSim

## Goal

Extend AArch64 Linux SwoleSim's host-intersected `AT_HWCAP` allow-list beyond Armv8.0-A + Armv8.0 crypto (`/quest/m2/arm64-crypto-sim.md`) to support Armv8.1-A LSE atomics (`HWCAP_ATOMICS`), `CRC32` (`HWCAP_CRC32`), `DOTPROD` (`HWCAP_ASIMDDP`), `RDM` (`HWCAP_ASIMDRDM`), and—gated on the 2026-12-31 `arm64-crypto-sim` cross-host CI parity rule (`rind` usage and `ubuntu-24.04-arm` advertisement)—Armv8.2 crypto (`HWCAP_SHA3`, `HWCAP_SHA512`), each gated individually on host `AT_HWCAP`, LLVM-verified, and proved against native full architectural state so modern Rust `outline-atomics`, SIMD/codec, and crypto benchmarks count their real hardware paths under `swole sim` on ARM64 Linux.

Non-goals: SVE/SVE2 or SME variable-length vector state (continue failing closed); enabling `HWCAP_SHA3` or `HWCAP_SHA512` unconditionally if `rind` does not require them or `ubuntu-24.04-arm` lacks them (preserving `arm64-crypto-sim`'s 2026-12-31 cross-host CI parity gate); software-emulating unsupported extensions on hosts that lack them; adding CLI knobs to select guest ISA profiles; changing x86-64 behavior or `SWOLE_PROTOCOL`.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after long-term vision backlog audit):

- ✅ Plan AArch64 modern ISA expansion (`LSE`, `CRC32`, `DOTPROD`, `RDM`, plus `SHA3`/`SHA512` subject to `arm64-crypto-sim`'s 2026-12-31 `rind` + `ubuntu-24.04-arm` cross-host parity gate) via host-intersected `AT_HWCAP` in `m3` after `/quest/m2/arm64-crypto-sim.md` establishes the host-intersected `AT_HWCAP` mechanism (rejected: stopping at Armv8.0 crypto; also bundling x86-64 non-elementwise EVEX masked memory forms here).

Implementation steps:

1. **Step 1 — Verify `ubuntu-24.04-arm` `AT_HWCAP` parity and `rind` Armv8.2 crypto gate:**
   - Check the live `AT_HWCAP` advertised by `ubuntu-24.04-arm` (`check.yml`) and `azure-arm` so `azure-arm.txt` cross-host CI parity holds after widening `SUPPORTED_HWCAP`.
   - Preserve `quest/m2/arm64-crypto-sim.md`'s 2026-12-31 gate: include `HWCAP_SHA3` and `HWCAP_SHA512` only if both `kixel-ai/rind` exercises them and `ubuntu-24.04-arm` advertises them; omit either bit (leaving it deferred) if either condition is false, and record the verified `AT_HWCAP` mask on both hosts in PR `## Validation`.

2. **Extend host-intersected `AT_HWCAP` policy and fingerprinting:**
   - In `crates/swolesim/src/aarch64/linux/mod.rs`, widen `SUPPORTED_HWCAP` to include `libc::HWCAP_ATOMICS | libc::HWCAP_CRC32 | libc::HWCAP_ASIMDDP | libc::HWCAP_ASIMDRDM` (plus `libc::HWCAP_SHA3` / `libc::HWCAP_SHA512` only when cleared by Step 1, keeping `AT_HWCAP2 = 0` unless an audited feature requires it).
   - Bump AArch64 `POLICY` in `crates/swolesim/src/implementation.rs` to describe the expanded host-intersected `AT_HWCAP` set, and confirm `crates/cargo-swole/src/fingerprint.rs` (`hidden_cpu_features`) and `swole doctor` report newly exposed features accurately on hosts with and without each extension.

3. **Audit decoder, register uses, and memory/cost accounting per extension:**
   - **LSE atomics (`HWCAP_ATOMICS`):** complete and audit `InstructionKind::LseAtomic` in `crates/swolesim/src/aarch64/decode.rs` and `crates/swolesim/src/aarch64/mod.rs` for `CAS`/`CASA`/`CASL`/`CASAL`, `CASP`/`CASPA`/`CASPL`/`CASPAL` (including exact register-pair `uses` for `Rs, Rs+1` and `Rt, Rt+1`), `SWP*`, `LDADD*`, `LDCLR*`, `LDEOR*`, `LDSET*`, `LDSMAX*`/`LDSMIN*`/`LDUMAX*`/`LDUMIN*`, and store-only aliases (`STADD*`, `STCLR*`, etc. where `Rt == 31`). Verify read-modify-write memory access tracing (`Rw::Write` matching Callgrind/x86-64 `LOCK` semantics) and ensure scratch-register remapping never collides with any LSE source/destination/pair register. Confirm shared-memory atomics follow SwoleSim's fail-closed or single-threaded lock rules cleanly.
   - **`CRC32` (`HWCAP_CRC32`):** allow `crc32{b,h,w,x}` and `crc32c{b,h,w,x}` (`0x1ac0_4000`..`0x1ac0_5c00`, `register()` opcode `16..=23` in `baseline.rs`) and verify `Alu` register-use tracking in `decode.rs`.
   - **`DOTPROD` (`HWCAP_ASIMDDP`) & `RDM` (`HWCAP_ASIMDRDM`):** allow `sdot`/`udot` (vector and indexed) and `sqrdmlah`/`sqrdmlsh` (scalar, vector, indexed) when their respective `HWCAP` bits are set, verifying `FpNeon` read-modify-write `Vd` tracking.
   - **Armv8.2 crypto (`HWCAP_SHA3`, `HWCAP_SHA512`, if cleared by Step 1):** allow `eor3`, `rax1`, `xar`, `bcax` (`HWCAP_SHA3`) and `sha512h`, `sha512h2`, `sha512su0`, `sha512su1` (`HWCAP_SHA512`), auditing 3-register and 4-register (`Vd`, `Vn`, `Vm`, `Va`) operand uses in `decode.rs`.
   - Keep every unallocated encoding and every unsupported extension (SVE, SME, I8MM, BF16, PAC, MTE, etc.) failing closed with a clear feature diagnostic.

4. **Mechanical proofs, cross-host CI parity, docs, and consumer validation:**
   - Extend `crates/swolesim/src/aarch64/linux/baseline/test.rs` to exhaustively verify every newly enabled feature set against `llvm-mc --disassemble --triple=aarch64` (`+lse`, `+crc`, `+dotprod`, `+rdm`, plus `+sha3`/`+sha2` if cleared by Step 1, and combinations) and refresh the blake3 verdict pins.
   - Extend `crates/swolesim/src/aarch64/linux/test/oracle.rs` with full architectural-state (`x0..x30`, `sp`, `nzcv`, `v0..v31`, `fpcr`, `fpsr`, memory) differential native-vs-translated tests for each extension (including `x28`/`x30` as LSE operands and `CASP` register pairs), plus fail-closed refusal tests when individual `AT_HWCAP` bits are masked off.
   - Refresh `crates/swolesim/src/aarch64/linux/test/oracle/azure-arm.txt` and check `ubuntu-24.04-arm` (`just arm-compare` / `check.yml`) parity; update `docs/reference.md` (AArch64 CPU features section).
   - Validate on `azure-arm` against `kixel-ai/rind` (including LSE-outlined atomics and SHA-384/512 if enabled) and `moq-dev/moq`, and run `nix develop --command quest gate just ci`.

## Hosts

- linux
- aarch64

## Required

- [arm64-crypto-sim](/quest/m2/arm64-crypto-sim.md) - establishes host-intersected `AT_HWCAP` gating and parameterized allow-list

## Related

- [aarch64-translator-and-runtime-soundness](/quest/m2/aarch64-translator-and-runtime-soundness.md) - cleans up AArch64 decoder register-use tracking first
- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - shares `crates/swolesim/src/aarch64/` translation pipeline
- [aarch64-oracle-pmu-parity](/quest/m3/aarch64-oracle-pmu-parity.md) - validates `instructions:u` parity across expanded AArch64 instruction classes
