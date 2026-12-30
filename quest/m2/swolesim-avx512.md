# [M] Add AVX-512 support to swolesim

## Goal

`crates/swolesim` translates and traces AVX-512 instructions—including EVEX opmask (`k1`–`k7`) masked loads/stores and EVEX gather/scatter—on top of `state.rs`'s existing full `XSAVE`/`XRSTOR` save/restore, and exposes host AVX-512 CPUID features under guest CPUID `POLICY` v4 so `swole sim` and `swole inspect` measure AVX-512 kernels (such as `rind`'s IFMA RSA and Zen 5 AES-GCM paths) directly with bit-exact repeatability.

Non-goals: emulating AVX-512 on hosts whose CPU lacks AVX-512, adding AMX tile or APX support (those remain hidden and refused), or changing KCachegrind's simulated cache/cycle formula.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ support AVX-512 in `crates/swolesim` instead of permanently hiding it, closing the biggest blind spot for `rind` (`93%` of RSA-2048 signing and Zen 5 AES-GCM run in AVX-512) since `state.rs:236-245` already saves/restores the full `XSAVE` state (`ZMM0..31` and `k0..k7`) and unmasked EVEX instructions already copy through `jit.rs` (rejected: keeping AVX-512 permanently hidden as an anti-goal).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ gate this quest on [swolesim-differential-oracle-and-fuzzing](/quest/m2/swolesim-differential-oracle-and-fuzzing.md) so EVEX masked and gather/scatter translation extends the live differential oracle from day one (rejected: running AVX-512 ahead of the differential oracle; moving AVX-512 to `m3`).

1. **Trace EVEX masked memory accesses and gather/scatter (`crates/swolesim/src/jit.rs`, `trace.rs`, `sim.rs`):**
   - Extend `Kind` in `crates/swolesim/src/trace.rs` with EVEX opmask-backed masked loads/stores (recording address + 64-bit opmask bitmask + element size/lane count/broadcast flag) and EVEX gather/scatter (recording base address, index vector `XMM`/`YMM`/`ZMM`, and opmask register `k1`–`k7`, supporting up to 16 active lanes).
   - In `crates/swolesim/src/jit.rs`, replace the two refusals at lines 378 and 404 (`"AVX-512 gather or scatter"` and `"AVX-512 masked memory access"`) with flag-free instrumentation that extracts the instruction's opmask register via `kmovq rcx, kN` (plus ZMM index bytes into the trace buffer for gather/scatter, verifying `MAX_ENTRIES` budget fits 512-bit gather/scatter). Handle EVEX compressed displacement (`disp8*N`) and embedded broadcast (`{1toN}`) accurately when computing accessed memory spans.
   - Update `crates/swolesim/src/trace.rs` (`decode_vector` / `Record`) and `crates/swolesim/src/sim.rs` so active lanes of EVEX masked accesses and gather/scatter charge exact `Dr`/`Dw`/cache-line misses (zero accesses when opmask is all-zero), and update `crates/swolesim/src/body.rs` (`ReturnKind::classify`) so ZMM constant returns and opmasked instructions remain classified accurately.
2. **Expose AVX-512 in guest CPUID and bump fingerprint policy (`crates/swolesim/src/implementation.rs`, `crates/cargo-swole/src/fingerprint.rs`):**
   - Stop masking `AVX512_7_0_EBX`, `AVX512_7_0_ECX`, `AVX512_7_0_EDX`, and `AVX512_BF16` in `pin_cpuid()` while keeping `RDRAND`, `RDSEED`, `AMX`, `AVX10`, and `APX` hidden.
   - Bump `POLICY` from `v3` to `v4` and `BACKEND` / `EVENTS` versions in `crates/swolesim/src/implementation.rs` so pre- and post-AVX-512 `sim` series never mix under one fingerprint.
   - Update `docs/reference.md`, `skills/swole/SKILL.md`, and `crates/cargo-swole/SKILL.md` where they state SwoleSim hides AVX-512.
3. **Verify correctness and real-world kernels:**
   - Add unit tests in `crates/swolesim/src/jit/test.rs`, `trace/test.rs`, and `sim/test.rs` covering EVEX masked loads/stores (zero mask, partial mask, broadcast, compressed disp8), EVEX 512-bit gather/scatter (signed 32/64-bit indices, partial masks), and `MAX_ENTRIES` budget.
   - Extend [swolesim-differential-oracle-and-fuzzing](/quest/m2/swolesim-differential-oracle-and-fuzzing.md)'s seeded x86-64 differential instruction generator and state comparison to cover EVEX masked loads/stores, EVEX gather/scatter, `ZMM0..31`, and opmask `k1`–`k7` registers (gating execution on host AVX-512 availability so non-AVX-512 hosts skip cleanly). On an AVX-512 Linux host (e.g., Zen 5), run the extended differential oracle and verify `swole sim` and `swole inspect` count `rind`'s AVX-512 RSA/AES-GCM benchmarks bit-identically across runs without skipping them.
   - Run `just ci` in `nix develop`.

## Hosts

- linux
- x86_64

## Required

- [Add differential x86-64 translator oracle and fuzzing for swolesim](/quest/m2/swolesim-differential-oracle-and-fuzzing.md) - establishes the differential execution oracle that EVEX masked and gather/scatter translation extends

## Related

- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - also edits `crates/swolesim/src/implementation.rs`
- [Split crates/swolesim/src/dispatch.rs into focused submodules](/quest/m3/split-swolesim-dispatch.md) - parallel `crates/swolesim` refactor
