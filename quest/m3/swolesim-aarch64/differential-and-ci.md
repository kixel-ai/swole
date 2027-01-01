# [S] Add AArch64 differential oracle, decoder fuzzing, and ARM Linux repeatability CI

## Goal

Mechanically prove the AArch64 SwoleSim translator and Linux runtime before enabling `swole sim` on ARM64: add a native-vs-translated ARM64 differential execution oracle (registers, NZCV, SIMD/FP, memory, signals, and PMU `instructions:u` parity where available), seeded decoder/relocation fuzzing, syscall/`MRS` refusal tests, and ARM64 repeatability CI checks.

Non-goals: enabling user-facing `swole sim` / `swole inspect` on ARM64 (owned by `/quest/m3/swolesim-aarch64/enable.md`).

## Plan

1. **Native-vs-translated ARM64 differential oracle:**
   - Compare full architectural state (`x0`–`x30`, `sp`, NZCV, `v0`–`v31`, memory, and recovered signal frames on `SIGSEGV`, `SIGILL`, and `SIGTRAP` via `BRK`, plus verifying that `UDIV`/`SDIV` by zero returns `0` without trapping) between native execution and `Dbt` translated execution across ALU/flag, branch/indirect-call, `ADR`/`ADRP`/literal-load relocation, NEON load/store, exclusive and LSE atomic, and SMC/W^X instruction families.
   - Verify exact `Ir` agreement against Linux `perf_event_open` `instructions:u` where the ARM host exposes PMU counters (explicitly skipping only when `perf_event_open` cannot open the counter).
2. **Seeded decoder and refusal fuzzing:**
   - Feed seeded random/mutated 32-bit ARM64 instruction words and truncated/unmapped code boundaries into the decoder/translator to verify zero panics and fail-closed refusal on unsupported/SVE/SME instructions, unimplemented syscalls, and unpinned `MRS` reads.
3. **Repeatability and CI gating:**
   - Verify byte-identical translated traces/counts across ASLR on/off, path lengths, and environment padding/reordering on `aarch64-unknown-linux-gnu`.
   - Exercise a long single-threaded `LDAXR`/`STLXR` loop across host preemption. Require identical instruction, memory and branch counts across runs, including when a host interrupt clears the exclusive monitor. Resolve any host-induced retries before enablement.
   - Run a cross-host fingerprint and count comparison between two distinct ARM64 Linux hosts (`azure-arm` and `ubuntu-24.04-arm`), confirming that either their counts match bit-for-bit under the same fingerprint or any CPU-dependent difference separates their fingerprints.
   - Wire the ARM64 oracle and repeatability tests into `.github/workflows/check.yml`'s `aarch64-linux` job and confirm they pass on native ARM Linux (`azure-arm` / `ubuntu-24.04-arm`).

## Hosts

- linux
- aarch64
