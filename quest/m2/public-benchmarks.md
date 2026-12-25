# [M] Publish reproducible cross-tool benchmarks for production SwoleSim

## Goal

Engineers evaluating `swole` have a public, reproducible benchmark harness under `benchmarks/` (excluded from default workspace builds) and `docs/benchmarks.md` comparing **production `cargo-swole`** on open workloads against gungraun/Valgrind Callgrind (speed + single-pass heap), proving bit-exact repeatability across runs/ASLR/checkout paths, and comparing regression sensitivity and A/A stability against Criterion, with a concise headline summary linked from `README.md`.

Non-goals: running cross-tool benchmarks in `just ci`; benchmarking private downstream repositories (`moq`, `rind`); replacing the historical prototype spike record in `docs/sim-backends.md`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship a public reproducible benchmark harness in `benchmarks/` + `docs/benchmarks.md` measuring production `cargo-swole` on open workloads (replacing reliance on the Dec 2026 out-of-tree prototype spike numbers in `docs/sim-backends.md`) while keeping `benchmarks/` out of `just ci` (rejected: leaving only private-checkout prototype numbers; adding Valgrind/gungraun runs to merge-queue CI).

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated reconciliation): ✅ require [bench-aa-false-verdicts](/quest/m2/bench-aa-false-verdicts.md), [sim-function-scoped-counting](/quest/m2/sim-function-scoped-counting.md), [remap-cargo-registry](/quest/m2/remap-cargo-registry.md), and [runnable-demo-and-readme](/quest/m2/runnable-demo-and-readme.md) so the published A/A stability, cross-path repeatability, and production SwoleSim results measure the fixed release candidate rather than pre-fix `v0.3.1` (rejected: publishing numbers before `#434` A/A verdicts and `SWOLE_BENCH_FN` land).

Implementation guidance:

- **Harness (`benchmarks/`):**
  - Add `benchmarks/` to root `Cargo.toml`'s `workspace.exclude` so default builds and `just ci` pay zero cost.
  - Build a small open-crate benchmark workload (e.g. JSON parse/serialize, SHA-256 hashing, string/table scan + allocation cases) written identically for `swole`, `gungraun` (or stock Valgrind Callgrind), and `criterion`.
  - Provide a reproducible runner script (`benchmarks/run.sh`) recording host CPU/kernel/versions and measuring three experiments:
    1. **Speed vs Callgrind / gungraun:** end-to-end wall-clock time to count instructions, cache/branch simulation, and heap allocations across the suite (pinned to one core or full parallel cores, reporting both).
    2. **Repeatability:** 5 fresh `swole sim` runs, ASLR on vs `setarch -R`, and two checkout directories of different path lengths, asserting 0-instruction and 0-event diff across all 13 simulated events and heap counts.
    3. **Regression sensitivity vs Criterion:** 0% A/A control and a seeded ~3% workload regression measured by `swole sim <base>`, `swole bench <base>`, and Criterion, comparing verdict clarity and wall-clock time.
- **Report & README link (`docs/benchmarks.md`, `README.md`):**
  - Record exact hardware, kernel, toolchain, crate versions, commands, raw results tables, and caveats in `docs/benchmarks.md` (with `benchmarks/run.sh` so anyone on x86_64 Linux can re-run it).
  - Add a compact 4-row verified headline summary to `README.md` linking `docs/benchmarks.md`.

## Hosts

- linux - SwoleSim and Valgrind Callgrind run on Linux
- x86_64 - SwoleSim translates x86_64 binaries
- nix - dev shell provides pinned tools alongside Valgrind

## Required

- [bench-aa-false-verdicts](/quest/m2/bench-aa-false-verdicts.md) - fixes hosted-runner A/A false verdicts before publishing `bench` stability results
- [sim-function-scoped-counting](/quest/m2/sim-function-scoped-counting.md) - settles SwoleSim counting scope before publishing production `sim` measurements
- [remap-cargo-registry](/quest/m2/remap-cargo-registry.md) - settles default cross-path `sim` repeatability before publishing repeatability proofs
- [runnable-demo-and-readme](/quest/m2/runnable-demo-and-readme.md) - refreshes `README.md` before inserting the verified benchmark summary table
