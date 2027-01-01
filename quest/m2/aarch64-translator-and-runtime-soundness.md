# [S] Fix AArch64 SwoleSim translator and runtime soundness bugs

## Goal

Close every confirmed register-corruption, shadow-stack, trace-offset, exclusive-monitor, trampoline-ABI, and cache-exhaustion soundness bug in AArch64 SwoleSim (`crates/swolesim/src/aarch64/` and `crates/swolesim/src/dispatch/arm.rs`), and prune dead/buggy AArch64 decoding.

Non-goals: AArch64 block chaining, `mode == 0` uninstrumented execution, or `CodeCache` mprotect redesign (tracked in `/quest/m3/aarch64-swolesim-fast-path.md`); Armv8.0 crypto extensions (tracked in `/quest/m2/arm64-crypto-sim.md`); splitting `aarch64/mod.rs` (tracked in `/quest/m3/split-swolesim-arch-and-monoliths.md`); changing x86-64's ignore-unknown Valgrind client-request behavior.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Fix the confirmed AArch64 translator and runtime soundness bugs in `m2` ahead of the `m3` fast-path and monolith-split quests (rejected: bundling correctness fixes into the `m3` fast-path rewrite; leaving post-index NEON `Rm` corruption or `BR` shadow-stack bugs open).

Implementation steps:

1. **Fix silent register corruption on post-index NEON structure loads/stores (`crates/swolesim/src/aarch64/decode.rs:312-321`):**
   - In `memory_uses`, record `gpr(word, 16, false)` when `is_structure(word) && writeback && ((word >> 16) & 31) != 31` (`LD1..LD4` / `ST1..ST4 [Xn], Xm`).
   - Add differential native-vs-translated tests in `crates/swolesim/src/aarch64/linux/test/oracle.rs` exercising post-index `LD1`/`ST1` with `x28` and `x30` as both base (`Rn`) and offset (`Rm`), verifying full architectural state (`x0..x30`, `sp`, `nzcv`, `v0..v31`, `fpcr`, `fpsr`, memory).

2. **Fix shadow call stack on indirect jumps `BR xN` (`crates/swolesim/src/aarch64/mod.rs:696-701`):**
   - Emit `Kind::Stack` for `InstructionKind::IndirectBranch { link: false, return_: false }` so `sim.jump(self.shadow.rsp)` receives the live guest `sp` on `Flow::IndirectJump` (matching x86-64 `jit.rs:1450`).
   - Add a test proving shadow-stack unwinding and attribution across a `BR xN` indirect jump (e.g., `longjmp`/tail-call style stack adjustment).

3. **Fix 4× off-by-one `CBZ`/`TBZ` trace skip offsets (`crates/swolesim/src/aarch64/mod.rs:995-1009, 1136-1166`):**
   - Change `let skip = 4 * mov_imm(a, 0).len() as u32;` to `4 * (1 + mov_imm(a, 0).len() as u32)` at all four sites (`trace_conditional_value` and `deferred_conditional_value`) so the branch jumps past `mov_imm` rather than onto its final `movk`.
   - Add a unit test decoding the emitted `CBZ`/`TBZ` stub and asserting the branch target lands cleanly after the `mov_imm` sequence.

4. **Fix adjacent `LDXR` / external `forward_exit` refusal in `translate_block` (`crates/swolesim/src/aarch64/mod.rs:1480-1519`):**
   - Allow `translate_block` to handle an active exclusive monitor window whose mismatch branch (`forward_exit`) targets a subsequent `LDXR` (adjacent Rust atomics) or lands past the exclusive store, routing external conditional exits cleanly through a post-window exit stub without tripping `"external conditional exit inside an exclusive monitor window"`.
   - Add a regression test exercising sequential CAS loops through `translate_block` (not only `translate_function`).

5. **Guard hardcoded `trampoline.rs` ABI offsets and handle code-cache exhaustion:**
   - Add compile-time `std::mem::offset_of!` assertions in `crates/swolesim/src/aarch64/emit.rs` (or `trampoline.rs`) covering every `ThreadState` and `GuestState` byte offset hardcoded in `crates/swolesim/src/aarch64/trampoline.rs`, and remove the two overwritten redundant loads: `ldr x30, [x28, #240]` in `swolesim_aarch64_run` (overwritten by `ldr x30, [x28, #816]` before `blr x30`) and `ldr x2, [x28, #880]` in `swolesim_aarch64_exit` (immediately overwritten by `ldr w2, [x28, #824]`).
   - In `crates/swolesim/src/dispatch/arm.rs:36-51`, flush the code cache and retry translation when the AArch64 code cache is full (matching x86-64 `code_for`), and add a unit test with a tiny code cache proving flush-and-retry succeeds without aborting.

6. **Prune dead/buggy AArch64 decoding:**
   - Delete dead `SystemRegister::DcZva => 64` in `crates/swolesim/src/aarch64/linux/sysreg.rs:27`, dead `#[allow(dead_code)] remap_x28` in `crates/swolesim/src/aarch64/emit.rs:151`, and the unallocated `0x4e00_1400` match in `crates/swolesim/src/aarch64/decode.rs:338`.
   - Either fix `CASP` register-pair `uses` in `decode.rs:455-470` (`Rs, Rs+1` and `Rt, Rt+1` instead of bits `14:10`) or prune unused LSE/LDAPR decode paths until an LSE-capable backend exists (prefer pruning unused decoding per `VISION.md` unless `aarch64/test.rs` requires it as shared core coverage).

7. **Verify:** run `nix develop --command quest gate just ci` on `aarch64-unknown-linux-gnu` (`azure-arm`) and x86-64 Linux, confirming `azure-arm.txt` repeatability and validating on `moq-dev/moq` and `kixel-ai/rind`.

## Hosts

- linux
- aarch64

## Related

- [arm64-crypto-sim](/quest/m2/arm64-crypto-sim.md) - touches `crates/swolesim/src/aarch64/decode.rs` and `baseline.rs`
- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - subsequent AArch64 performance architecture work
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - subsequent split of `crates/swolesim/src/aarch64/mod.rs`
