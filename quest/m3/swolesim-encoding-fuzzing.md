# [S] Add seeded arbitrary-encoding x86-64 translator and decoder fuzzing

## Goal

Upgrade `crates/swolesim`'s x86-64 translator and decoder fuzzing beyond `#556`'s small hand-coded 8-opcode `corpus()` and 7-opcode `body/test.rs` alphabet to seeded arbitrary and mutated x86-64 encodings (legacy prefixes, REX/VEX/EVEX, ModRM/SIB, displacements, broadcasts, opmasks, and truncated/invalid byte sequences), verified against `iced-x86` decoding, `Jit::translate` / `plan()` invariants, and broadened encoder-generated differential execution.

Non-goals: adding a runtime fuzzing dependency to `swolesim`, introducing consumer config knobs, or bloating `crates/swolesim/src/test/oracle.rs` further.

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` after 24h PR audit):

- ✅ Add an `[S]` `m3` quest for seeded arbitrary-encoding x86-64 translator/decoder fuzzing while leaving open `m3` PRs `#574` (zygote) and `#577` (cycle-model spike) to their existing go/no-go gates (rejected: skipping extra fuzzing; dropping `#574` or `#577` now).

Implementation steps:

1. **Create a dedicated sibling module (`crates/swolesim/src/test/fuzz.rs`):**
   - Keep default `cargo test` bounded and deterministic, extensible via `SWOLESIM_FUZZ_SEED` and `SWOLESIM_FUZZ_ITERS`, with zero new crate dependencies.
2. **Arbitrary-encoding decoder and translator planner fuzzing:**
   - Generate seeded random byte streams plus structured prefix/REX/VEX/EVEX/ModRM/SIB/opmask mutations and feed them through `iced_x86::Decoder`, `Jit::translate`, `plan_with_avx512`, and `ReturnKind::classify`.
   - Assert invariants across every generated block: never panics; every accepted instruction's emitted trace-entry delta equals `Kind::entries()`; no emitted instrumentation instruction uses an ISA feature outside the configured host/policy mask (e.g., no AVX-512BW `KMOVQ` when `avx512bw` is off); and unsupported forms (AMX, non-elementwise EVEX masked memory, 32-bit-address gather/REP, unmapped truncations) fail closed with `Err(...)` rather than miscounting.
3. **Broadened `iced-x86` `Encoder`-generated differential execution:**
   - Replace reliance on tiny hand-encoded opcode tables by synthesizing randomized safe instruction sequences via `iced_x86::Encoder` spanning all 16 GPRs, high-8 registers, `XMM`/`YMM` (and `ZMM`/`K1`–`K7` on AVX-512 hosts), ModRM/SIB addressing modes, RIP-relative loads/stores, and conditional/indirect control flow, comparing native vs `Dbt` architectural state and `Ir`.
4. **Verification:** Run `just ci` in `nix develop` on x86_64 Linux (plus an extended `SWOLESIM_FUZZ_ITERS` soak run recorded in the PR validation notes).

## Related

- [pre-release-avx512-and-hygiene-fixes](/quest/m2/pre-release-avx512-and-hygiene-fixes.md) - fixes the `K1` and AVX-512BW `KMOVQ` translator bugs this fuzzer guards against regressing

## Hosts

- linux
- x86_64
