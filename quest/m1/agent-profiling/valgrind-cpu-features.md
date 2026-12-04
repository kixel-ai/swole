# [M] Surface Valgrind-hidden CPU features and native-only rows

## Goal

`swole sim` discovers harness benchmarks under Valgrind so benchmarks gated on host CPU features hidden by Valgrind (such as ADX, BMI2, or AVX-512 in Graviola) never fail a whole-workspace run with `SWOLE_BENCH names X, which no benchmark is`, while explicitly reporting both the CPU features Valgrind hides from the host and any native-only benchmarks skipped under `sim`.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ list `sim` harness benchmarks under Valgrind and diff against native listing + host CPUID to warn and report `hidden_cpu_features` and `skipped_by_valgrind` in stderr and `--report` (rejected: keeping native listing and failing loudly on vanished rows, which breaks whole-workspace `swole sim` on repos like `rind`).

Implementation guidance:

- Today `cargo::list()` runs `SWOLE_LIST=1` natively on the host CPU. Benchmarks whose `args` check `is_x86_feature_detected!` register natively and then vanish when `sim` runs them under Valgrind's emulated CPUID.
- For `sim`, run the harness listing under the same Valgrind configuration (with `--instr-atstart=no` / lightweight listing) AND compare against the native listing (or detect the set difference):
  - Whole-workspace `swole sim` (no `--benchmarks`) counts all Valgrind-available rows and prints a clear stderr warning naming each native-only row skipped because it is absent under Valgrind, citing the hidden CPU features.
  - Explicit `--benchmarks <file>` naming a native-only row fails loudly with an explicit diagnostic ("listed natively, absent under Valgrind; Valgrind hides host CPU features: adx, avx512f, ...") unless `--allow-missing` is passed.
- Decode key x86_64 feature bits (ADX, BMI1/BMI2, AVX, AVX2, AVX-512*, FMA, SHA, AES, PCLMULQDQ, VAES, VPCLMULQDQ, POPCNT, LZCNT, RDRAND/RDSEED) from host `__cpuid_count` vs Valgrind's probed CPUID in `fingerprint.rs`.
- Record `hidden_cpu_features` and `skipped_by_valgrind` in `sim` `--report` JSON (additive fields, `schema_version: 1`) and print a one-line stderr note on `sim` startup when the host has major SIMD/crypto features Valgrind hides (flagging distortions like `ring` RSA-2048 falling back to non-ADX paths at `+45%` instructions).
- Do not change the `sim` fingerprint hash for unchanged environments (keep CPUID leaf hashing as-is).
- Document in `AGENTS.md` that whole-workspace `sim` skipping native-only rows recorded in `skipped_by_valgrind` is an explicit, labeled exception to the fail-on-unmeasured rule (while explicit `--benchmarks` selection still fails loudly unless `--allow-missing` is passed).
- Add tests exercising a benchmark gated on a feature Valgrind hides (or simulated CPUID mismatch) for both whole-workspace skip + warning and explicit `--benchmarks` failure.

## Hosts

- linux - `sim` and Valgrind CPUID probing run on x86_64 Linux

## Related

- [Add swole doctor and structured degraded-host hints](/quest/m1/agent-profiling/doctor.md) - surfaces hidden CPU features in host readiness check
- [Fix alloc-site mismatches and collect allocation histograms](/quest/m1/agent-profiling/alloc-sites-and-histograms.md) - native-vs-Valgrind CPUID divergence can also skew allocation counts
