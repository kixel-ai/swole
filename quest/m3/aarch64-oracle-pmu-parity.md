# [S] Expand AArch64 SwoleSim differential PMU instruction-count parity

## Goal

Bring AArch64 Linux SwoleSim's hardware PMU verification (`crates/swolesim/src/aarch64/linux/test/oracle.rs:250`) to parity with x86-64's differential PMU oracle (`VISION.md` Bold Bet #2): validate exact `instructions:u` agreement between native execution and SwoleSim `Ir` across every supported AArch64 instruction class (ALU, conditional/compare/test/indirect branches, integer & NEON loads/stores, exclusive atomics, Armv8.0 crypto when present, and fault-recovery paths) with fail-closed post-open PMU diagnostics.

Non-goals: requiring a PMU on VMs where `perf_event_open` returns `EACCES`/`ENOENT`/`EOPNOTSUPP` (keep clean pre-open skip reporting); duplicating x86-64's `worker.rs` RPC daemon; changing AArch64 `Ir` definitions unless a genuine native-vs-SwoleSim instruction-count discrepancy is uncovered.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after long-term vision backlog audit):

- ✅ Plan AArch64 differential PMU instruction-count parity in `m3` alongside `/quest/m3/swolesim-loader-and-syscall-fuzzing.md` to close the remaining `VISION.md` verification gap on ARM64 Linux (rejected: leaving AArch64 PMU parity at a single 4-instruction loop).

Implementation steps:

1. **Harden the AArch64 PMU measurement helper in `crates/swolesim/src/aarch64/linux/test/oracle.rs`:**
   - Replace the ad-hoc single-loop `instructions_u` setup with a reusable AArch64 PMU helper (sharing the lightweight fail-closed post-open diagnostic patterns with `/quest/m3/simplify-x86-oracle-isolation-and-pmu.md`: fail loud on post-open `ioctl`/`read` errors, short reads, `time_enabled == 0`, multiplexing `time_running != time_enabled`, backwards counts, or unexpected `Ir` drift, while cleanly reporting a skip only when `perf_event_open` is unavailable on the host).
   - Measure and subtract the exact fixed `PERF_EVENT_IOC_ENABLE`/`DISABLE` + `blr`/`ret` harness overhead via a zero-body calibration fixture, asserting that calibration itself is stable across repeats before comparing guest workloads.

2. **Cover all supported AArch64 instruction classes:**
   - Exercise native `instructions:u` vs. SwoleSim `Ir` across:
     - Tight ALU and flag-setting loops (immediate, shifted/extended register, multiply/divide, `csel`/`cinc`).
     - Taken and untaken `B.cond`, `CBZ`/`CBNZ`, `TBZ`/`TBNZ`, `BL`/`RET`, `BR`/`BLR`, `ADR`/`ADRP`, and literal loads.
     - Integer and NEON/FP loads and stores (pair `LDP`/`STP`, pre/post-index, structure `LD1`/`ST1`, SIMD arithmetic).
     - Exclusive atomic loops (`LDAXR`/`STLXR` retry + success paths, `CLREX`) and ordered loads/stores (`LDAR`/`STLR`).
     - Armv8.0 crypto instructions (`aese`/`aesmc`/`pmull`/`sha1*`/`sha256*`) when exposed by the host's `AT_HWCAP` (and LSE/modern ISA fixtures once `/quest/m3/arm64-modern-isa-sim.md` lands).
     - `mode == 0` vs `mode == 1` bracketing transitions (once `/quest/m3/aarch64-swolesim-fast-path.md` introduces `mode == 0`).
   - Fail loud on any mismatch between native `instructions:u` and SwoleSim `Ir` and fix any counting discrepancy uncovered in `crates/swolesim/src/aarch64/`.

3. **Verify on real ARM64 PMU hardware and non-PMU CI:**
   - Run `nix develop --command quest gate just ci` on `azure-arm` (confirming every PMU parity case runs and passes with zero skips) and verify clean pre-open skip behavior on hosts without `perf_event_open` access (such as `ubuntu-24.04-arm`).

## Hosts

- linux
- aarch64

## Related

- [aarch64-translator-and-runtime-soundness](/quest/m2/aarch64-translator-and-runtime-soundness.md) - fixes AArch64 translator bugs first
- [arm64-crypto-sim](/quest/m2/arm64-crypto-sim.md) - adds Armv8.0 crypto instructions to cover when host supports them
- [simplify-x86-oracle-isolation-and-pmu](/quest/m3/simplify-x86-oracle-isolation-and-pmu.md) - aligns PMU helper structure and fail-closed diagnostics across x86-64 and AArch64
- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - adds `mode == 0` and block chaining whose `Ir` parity this suite guards
- [arm64-modern-isa-sim](/quest/m3/arm64-modern-isa-sim.md) - adds LSE/modern ISA classes to extend parity to
