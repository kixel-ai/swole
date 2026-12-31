# [S] Fix AVX-512 JIT instrumentation, aarch64 preload lints, and prune refusals.rs

## Goal

Fix the concrete regressions and cleanup gaps introduced on `main` ahead of publishing `swolesim` and cutting `v0.5.0`: correct `swolesim`'s AVX-512 `Emit::record` instrumentation and ISA gate, restore fail-closed EVEX refusal coverage, validate live `rind` AVX-512 benchmarks and clean `just ci`, lint `preload_bench.rs` on `aarch64-unknown-linux-gnu`, delete the brittle `refusals.rs` AST-grep meta-test and its `syn`/`quote` dev-dependencies, and clean up `bench`'s test module layout.

Non-goals: changing public harness APIs, `SWOLE_PROTOCOL`, JSON report schemas, or removing `#563`'s `schema.rs` serializer snapshots, `undocumented_unsafe_blocks`, `_lint-swole-dependencies`, or `_lint-preloads` gates.

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` after 24h PR audit):

- ✅ Fix the `#571`, `#563`, and `#570` regressions in one `[S]` `m2` quest gating [publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md) and [announce-swole](/quest/m2/announce-swole.md) so `swolesim` and `v0.5.0` do not ship with AVX-512 JIT bugs or untested `rind` AVX-512 paths (rejected: leaving `v0.5.0` unblocked; dropping).
- ✅ Delete `crates/cargo-swole/src/refusals.rs` and its `syn`/`quote` dev-dependencies, superseding the refusal-catalog part of `#563`, while keeping real end-to-end integration refusal tests and adding the missing EVEX refusal test (rejected: keeping `refusals.rs` and manually registering EVEX strings).

Implementation steps:

1. **Fix `swolesim` AVX-512 `Emit::record` and ISA gating (`crates/swolesim/src/jit.rs`, `crates/swolesim/src/implementation.rs`):**
   - Remove the unnecessary and duplicated `K1` save/set/restore sequence (`uses_k1`, `slot::S0 + 4`/`S0 + 5`, and the redundant `u64::MAX` reload inside `Src::Vector`) from `Emit::record`. `iced-x86`'s `EVEX_Vmovdqu64_zmmm512_k1z_zmm`, `EVEX_Vextracti32x4_xmmm128_k1z_zmm_imm8`, and `EVEX_Vextracti64x4_ymmm256_k1z_zmm_imm8` encode unmasked `k0` (`op_mask == Register::None`, `aaa = 000`) unless `set_op_mask` is explicitly called, so they never read `k1`. Add a unit test decoding `Emit::record`'s emitted bytes for `ZMM` and high-`YMM`/`XMM` sources to prove unmasked encoding and zero `K1` clobber/writes.
   - Close the AVX-512BW vs AVX-512F mismatch: `Src::Mask` currently emits `Code::VEX_Kmovq_r64_kr` (which requires AVX-512BW) while `plan()` only checks `avx512f`. Either emit `Code::VEX_Kmovw_r32_kr` (AVX-512F) for `<= 16`-lane masks and gate 32/64-lane `VEX_Kmovq_r64_kr` on `avx512bw`, or gate AVX-512 exposure and planning consistently on both `avx512f` and `avx512bw` (hiding AVX-512 cleanly if `avx512bw` is absent). Add a unit test verifying an AVX-512F-without-BW feature set never emits `KMOVQ`.
   - Restore fail-closed EVEX refusal coverage in `crates/cargo-swole/tests/integration/run.rs`: keep the passing AVX-512 fixture on AVX-512 hosts, and add an end-to-end refusal test asserting that an unsupported non-elementwise EVEX masked memory form fails closed with its diagnostic.
   - Run live `swole sim` on `rind`'s AVX-512 benchmarks (`aes_gcm` / RSA) on an AVX-512 Linux host (providing OpenSSL in the validation dev shell as needed) and confirm bit-exact repeatability and clean `nix develop --command just ci` without skipping preload builds.
2. **Fix `_lint-preloads` and prune `refusals.rs`:**
   - Update `_lint-preloads` in `justfile` so `aarch64-unknown-linux-gnu` lints `preload_bench.rs` and `--cfg heap preload_bench.rs` alongside `preload_test.rs` (matching `crates/cargo-swole/build.rs`).
   - Delete `crates/cargo-swole/src/refusals.rs`, remove its module hook in `crates/cargo-swole/src/lib.rs`, and remove `syn` and `quote` from `[dev-dependencies]` in `crates/cargo-swole/Cargo.toml` (updating `Cargo.lock`). Preserve `schema.rs`, `undocumented_unsafe_blocks`, `_lint-swole-dependencies`, and `_lint-preloads`.
3. **Tidy `bench` test modules:**
   - Rename the `#[cfg(test)]`-only `crates/cargo-swole/src/bench/orchestration.rs` (or fold it under `bench/test/`) so test-only code is not named like a production submodule alongside `process.rs`/`report.rs`/`stats.rs`, and co-locate the `bench` Monte Carlo stats tests cleanly with `bench/stats/test.rs` (or a unified `bench/test/` module).
4. **Verify:** Run full `just ci` in `nix develop` cleanly on x86_64 Linux (including AVX-512 oracle + integration tests) and verify `just _lint-preloads` on `aarch64-unknown-linux-gnu` where available.

## Hosts

- linux
- x86_64 - AVX-512 host for live `rind` verification and AVX-512 oracle checks
