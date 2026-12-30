# [M] Spike a deterministic microarchitectural cycle model in swolesim

## Goal

Produce a measured prototype and written evaluation (`docs/sim-cycle-model.md`) comparing KCachegrind's flat 1-cycle-per-instruction formula (`Ir + 10*L1 + 100*LL + 20*misp`) against a deterministic instruction-latency, execution-port, and dependency-chain microarchitectural cycle model built over `swolesim`'s existing deterministic trace—validated against real-hardware `swole bench` cycle counts (`cycles:u`) across `moq`, `rind`, and synthetic latency/ILP/SIMD workloads—with a clear go/no-go verdict and production quest split.

Non-goals: shipping a breaking fingerprint/cycle-model change in this spike PR, modeling host-specific nondeterminism (SMT contention, thermal throttling, DVFS), or turning SwoleSim into a full cycle-accurate gem5 clone.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ spike a deterministic microarchitectural cycle model in `crates/swolesim` so `sim`'s `estimated cycles` reflects real-core bottlenecks (instruction latencies like `div`/`mul`/`vaesenc`, register dependency chains, ILP/superscalar issue width, and cache miss overlap) rather than treating every instruction as 1 cycle in-order (rejected: keeping KCachegrind's 2002 flat-IPC formula forever without measuring a better deterministic model).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ move to `m3` and gate on [swolesim-avx512](/quest/m2/swolesim-avx512.md) so correlation against hardware `cycles:u` runs after `v0.5.0`, soundness verification, and AVX-512 land rather than against scalar/AVX2 fallback kernels (rejected: dropping this spike; keeping it unblocked in `m2`).

1. **Prototype a deterministic microarchitectural simulator over `swolesim`'s trace (archived on a `spike/swolesim-cycle-model` tag):**
   - Extract per-instruction static metadata once at block translation time in `crates/swolesim/src/jit.rs` using `iced-x86`'s `InstructionInfo` (read/written architectural registers, memory operands, instruction class/width/latency/port class—e.g., ALU, load, store, branch, FP/SIMD, mul/div, AES/SHA/crypto, vector widths).
   - Model a clean, deterministic modern out-of-order core (e.g., fixed-parameter Zen-class / Skylake-class reference core: finite ROB/issue width, register-readiness timestamps for RAW dependencies, execution port throughput queues, and existing L1/LL/branch-mispredict flush penalties, with zero nondeterminism).
   - Keep trace walking fast: precompute per-block dependency summaries or compact uop descriptors so simulation overhead stays within a small factor of the current `Sim::process` cost.
2. **Validate correlation against real hardware `swole bench` (`cycles:u`) and measure overhead:**
   - **Same-code-path gate:** before comparing simulated cycles against native `cycles:u`, verify that `sim` and `bench` execute the same kernel (checking that `sim` `Ir` matches native `instructions:u` within the expected bracket/call overhead), leveraging [swolesim-avx512](/quest/m2/swolesim-avx512.md) so correlation tables on AVX-512 hosts compare matching native and simulated kernels rather than an AVX-512 native kernel against a scalar/AVX2 fallback.
   - Compare current KCachegrind `estimated cycles` vs. prototype microarch `estimated cycles` against real-hardware `swole bench` `cycles:u` (both absolute ratio accuracy and directional agreement on optimization diffs) across:
     - synthetic microbenchmarks where flat IPC fails (`div` dependency chain vs. independent `add`s, pointer chase vs. parallel loads, scalar vs. AVX2/AVX-512 SIMD, unrolled ILP vs. serial loop);
     - real `moq` benchmarks (`moq-net` `varint`, `moq-json` `codec`, `kio`) and `rind` crypto benchmarks (`sha2`, `aes_gcm`, `rustls`, RSA).
   - Measure end-to-end `swole sim` runtime overhead (median wall time and peak RSS) and confirm 100% bit-exact repeatability across runs and hosts.
3. **Record verdict and production design in `docs/sim-cycle-model.md`:**
   - Report correlation tables (rank correlation, median error, false-direction rate on real diffs) and simulation speed overhead.
   - Recommend whether to replace `estimated cycles` (bumping `EVENTS`/`BACKEND` fingerprint), keep a single canonical reference-core model, and split production work into `[S]`/`[M]` quests (or record a no-go if overhead outweighs accuracy gains).
   - Keep zero throwaway prototype code on `main` and run `just ci`.

## Hosts

- linux
- x86_64

## Required

- [Add AVX-512 support to swolesim](/quest/m2/swolesim-avx512.md) - ensures SIMD/AVX-512 kernels match between `sim` and native `cycles:u` correlation runs

## Related

- [Add differential x86-64 translator oracle and fuzzing for swolesim](/quest/m2/swolesim-differential-oracle-and-fuzzing.md) - verifies trace invariants stay intact
- [Split crates/swolesim/src/dispatch.rs into focused submodules](/quest/m3/split-swolesim-dispatch.md) - parallel `crates/swolesim` cleanup
