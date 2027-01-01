# [S] Expose host-supported Armv8.0 crypto extensions in AArch64 SwoleSim

## Goal

Expose host-supported Armv8.0 cryptographic extensions (`aes`, `pmull`, `sha1`, `sha2`) in SwoleSim's aarch64 Linux guest CPU via host-intersected `AT_HWCAP` gating, with LLVM-verified per-feature allow-listing and differential oracle proofs, so `swole sim` deterministically counts ARM64 crypto benchmarks—including hardware-accelerated Armv8.0 AES/PMULL/SHA-1/SHA-256 paths and all 148 `kixel-ai/rind` `sha2` cases (with any SHA-384/512 cases taking their software fallback)—without refusing hosts that lack crypto extensions.

Non-goals: adding Armv8.2+ crypto extensions (`sha3`, `sha512`) in this quest (defer to a follow-up only if both `rind` requires them and `ubuntu-24.04-arm` advertises them); adding CLI flags or config knobs to select guest ISA profiles; software-emulating crypto instructions on hosts without hardware support.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` for [#615](https://github.com/kixel-ai/swole/issues/615)):

- ✅ Derive the aarch64 Linux guest `AT_HWCAP` as `host_hwcap & SUPPORTED_HWCAP` (initially `HWCAP_FP | HWCAP_ASIMD | HWCAP_AES | HWCAP_PMULL | HWCAP_SHA1 | HWCAP_SHA2`, i.e. `0x7b` on crypto-capable hosts, with `AT_HWCAP2 = 0`) instead of a fixed wider baseline — mirrors x86_64's host-derived policy in `crates/swolesim/src/cpuid.rs`, keeps one shared fingerprint (`0x7b`) across modern ARM64 servers (`azure-arm` and `ubuntu-24.04-arm`), degrades cleanly to `FP | ASIMD` (`0x3`) on non-crypto hosts, and scales cleanly to future ISA extensions (rejected: fixed Armv8.0+crypto floor refusing non-crypto hosts; leaving crypto benchmarks to `swole bench`; software-emulating crypto behind a CLI knob).
- ✅ Scope initial support to Armv8.0 crypto (`aes`, `pmull`, `sha1`, `sha2`) and defer Armv8.2 crypto (`sha3`, `sha512`) unless both `rind` requires them and `ubuntu-24.04-arm` advertises them — preserves `azure-arm.txt` cross-host CI parity (rejected: enabling Armv8.2 crypto unconditionally).

Implementation steps:

1. **Host-intersected `AT_HWCAP` / `AT_HWCAP2` policy and fingerprinting:**
   - In `crates/swolesim/src/aarch64/linux/mod.rs`, replace fixed `AUXV` (`HWCAP_FP | HWCAP_ASIMD`) with `SUPPORTED_HWCAP = libc::HWCAP_FP | libc::HWCAP_ASIMD | libc::HWCAP_AES | libc::HWCAP_PMULL | libc::HWCAP_SHA1 | libc::HWCAP_SHA2`, a pure `guest_auxv(host_hwcap: u64) -> crate::loader::Auxv` (`hwcap: host_hwcap & SUPPORTED_HWCAP`, `hwcap2: 0`, `minsigstksz: SIGFRAME_SIZE as u64`), and `auxv()` reading `libc::getauxval(libc::AT_HWCAP)`.
   - In `crates/swolesim/src/implementation.rs`, bump AArch64 `POLICY` to `AArch64 v2` (describing host-intersected `AT_HWCAP` over Armv8.0-A FP/ASIMD + AES/PMULL/SHA1/SHA2, `AT_HWCAP2` zeroed, EL0 system registers pinned), update `cpu()` and its doc comment (L120, which currently says "the same on every host") to format the host-intersected `auxv()`, update `worker()` to verify `launch.cpu` against the computed `auxv()` and pass `aux.hwcap` into `jit::Jit::new(aux.hwcap)`, and update the aarch64 `ISA` refusal hint if needed.
   - In `crates/cargo-swole/src/fingerprint.rs`, update the `HWCAPS` doc comment (L534-536); `hidden_cpu_features(host, guest)` already diffs `hwcap`/`hwcap2` line-by-line so `aes`, `pmull`, `sha1`, `sha2` automatically drop out of hidden features on crypto-capable hosts while remaining reported as hidden on non-crypto hosts.
   - In `crates/cargo-swole/src/doctor.rs` and `crates/cargo-swole/src/doctor/test.rs`, verify `simulator()` dynamically prints the host-intersected `AT_HWCAP`/`AT_HWCAP2` and replace the hardcoded `", AT_HWCAP 0x3, AT_HWCAP2 0x0)"` assertion in `doctor/test.rs` with the expected guest `AT_HWCAP` for the host.

2. **Per-feature allow-list, decoder verification, and fail-closed diagnostics:**
   - Parameterize `crates/swolesim/src/aarch64/linux/baseline.rs` (renaming the module if cleaner) by guest `hwcap: u64` so each extension's exact encodings are allowed only when its `AT_HWCAP` bit is set, returning a structured refusal naming the missing feature (or unsupported ISA) otherwise:
     - `HWCAP_AES` (bit 3): `aese`, `aesd`, `aesmc`, `aesimc` (`0x4e28_4800`..`0x4e28_7800`: `word >> 24 == 0x4e`, `size == 0`, bit 21 set, bits 20:17 = `4`, bits 16:12 in `4..=7`, bits 11:10 = `0b10`).
     - `HWCAP_PMULL` (bit 4): 64-bit `pmull` / `pmull2` (`0x0ee0_e000` / `0x4ee0_e000`: `!u && size == 3`, `opcode == 14`, `!bit(11) && !bit(10)`).
     - `HWCAP_SHA1` (bit 5): 3-register `sha1c`, `sha1p`, `sha1m`, `sha1su0` (`0x5e00_0000`..`0x5e00_3000`: `word >> 24 == 0x5e`, `size == 0`, `!bit(21)`, `!bit(15)`, bits 14:12 in `0..=3`, bits 11:10 = `0b00`) and 2-register `sha1h`, `sha1su1` (`0x5e28_0800`, `0x5e28_1800`: `word >> 24 == 0x5e`, `size == 0`, bit 21 set, bits 20:17 = `4`, bits 16:12 in `0..=1`, bits 11:10 = `0b10`).
     - `HWCAP_SHA2` (bit 6): 3-register `sha256h`, `sha256h2`, `sha256su1` (`0x5e00_4000`..`0x5e00_6000`: same 3-reg mask with bits 14:12 in `4..=6`, keeping unallocated `7` refused) and 2-register `sha256su0` (`0x5e28_2800`: same 2-reg mask with bits 16:12 = `2`).
   - Update `crates/swolesim/src/aarch64/linux/jit.rs` (`Jit::new(hwcap)` and `Jit::translate`) to gate translation against the guest's `hwcap` and surface the missing-feature diagnostic on refusal.
   - Audit `crates/swolesim/src/aarch64/decode.rs` (`is_fp_neon`, `fp_neon_uses`, `is_unallocated`) for every newly allowed crypto encoding—in particular read-modify-write `Vd` forms (`aese`/`aesd`/`sha1*`/`sha256*`) and 2-register forms with no `Vm`—to ensure accurate register-use tracking and zero unallocated bit patterns slipping through. Confirm crypto instructions classify cleanly under existing `FpNeon` non-memory cost accounting (`1` instruction / `1` base cycle, no custom cycle-model changes required).

3. **Mechanical proofs, oracle snapshots, docs, and consumer validation:**
   - Update `crates/swolesim/src/aarch64/linux/baseline/test.rs`: re-verify the allow-list against `llvm-mc --disassemble --triple=aarch64` per feature set (baseline `+v8a,+fp-armv8,+neon`, `+aes`, `+sha2`, and combined) and update the blake3 verdict pin(s).
   - Extend `crates/swolesim/src/aarch64/linux/test/oracle.rs`:
     - Add differential execution cases comparing native vs. translated full architectural state (`x0..x30`, `sp`, `nzcv`, `v0..v31`, `fpcr`, `fpsr`, memory) for `aese`/`aesd`/`aesmc`/`aesimc`, 64-bit `pmull`/`pmull2`, `sha1*`, and `sha256*` (gated on host `AT_HWCAP` bits).
     - Add fail-closed refusal tests proving a guest configured with `hwcap = HWCAP_FP | HWCAP_ASIMD` still refuses `aes`/`pmull`/`sha1`/`sha2` encodings with a clear diagnostic, and a crypto-enabled guest still refuses `lse`, `dotprod`, `crc32`, `sha3`, and `sha512`.
   - Update `crates/swolesim/src/aarch64/linux/test.rs` and `crates/swolesim/src/aarch64/linux/test/oracle/repeat.rs` for `auxv()`, and refresh `crates/swolesim/src/aarch64/linux/test/oracle/azure-arm.txt` on `azure-arm` (expecting `hwcap: 000000000000007b` and `auxv=0x7b/0x0` with unchanged counts/trace). Ensure `repeat.rs` does not fail on non-crypto Armv8.0 hosts (e.g., compare `counts` and `trace` against the checked-in pin while asserting the `hwcap`/`auxv` fields match `auxv()`, or run the repeatability check with a fixed guest `Auxv`).
   - Update `docs/reference.md` (AArch64 guest CPU and fingerprinting sections around L627-640 and L1145-1150, removing the claim that every aarch64 host presents the same guest CPU) and `crates/cargo-swole/SKILL.md` (L179) along with its mirror `skills/swole/SKILL.md` (note: editing `SKILL.md` requires maintainer review under agent-rules governance during implementation).
   - Validate on `azure-arm` (`aarch64-unknown-linux-gnu`) against all 148 `kixel-ai/rind` `sha2` cases (plus `aes`/AEAD cases) and `moq-dev/moq` (`moq-net`), and run `nix develop --command quest gate just ci`.

## Hosts

- linux
- aarch64

## Closes

- [#615](https://github.com/kixel-ai/swole/issues/615)
