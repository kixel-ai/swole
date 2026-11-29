# [M] Reuse verified local sim and quick results

## Goal

Plain `swole sim` and `swole quick` reuse a previous local result for a selected single-threaded benchmark when the executable, traced inputs, and mode fingerprint match (with `--no-cache` to bypass reuse). An identical rerun avoids the Valgrind or native perf invocation.

## Plan

- ✅ Reuse exact `sim` results automatically. A selected benchmark whose count can vary (such as a threaded/sampled benchmark) takes fresh samples on each run, preserving its spread.
- ✅ Decided 2026-11-28 (maintainer, `/quest-plan`, revising [kixel-ai/swole#48](https://github.com/kixel-ai/swole/pull/48)): also add local-only reuse for single-threaded `swole quick` keyed by `binary_hash`, native fingerprint, and traced inputs, with `--no-cache` to force fresh measurement (rejected: keeping `quick` always fresh on every run).
- ✅ Decided 2026-11-28 (maintainer, `/quest-plan`): keep `sim` and `quick` reuse local in `m0`, and share exact `sim` results across hosts via `mbx-cache` in [m1](/quest/m1/sim-mbx-cache.md) reusing `swole test`'s HTTP client so `m0` (`0.1.0` publish) is not delayed (rejected: shipping remote `mbx-cache` for `sim` in `m0`; keeping `sim` local-only).
- ✅ Decided 2026-11-28 (maintainer, `/quest-plan`): start with a hard requirement on cacheability and determinism (on every exact `sim` run, including `--no-cache`, pin/fingerprint all setup inputs and fail on unpinned measured-call file/env reads or any setup inputs that cannot be verified; `--no-cache` only bypasses cache lookup and storage and never disables `sim` exactness checks, while threaded/sampled benchmarks still sample fresh and skip cache) and validate against `moq`; relax specific traits to a detect-and-disable-cache hybrid only if `moq` proves the hard requirement too rigid (rejected: starting with hybrid before measuring on `moq`; detect-and-disable everywhere).
- Validate executable and loaded code identity, launch options, the mode fingerprint, and all setup inputs and runtime fixtures recorded by `preload.so` (including missing-path observations and directory memberships). Cache complete successful results only. Treat the two sides of a comparison independently and require all data requested by the caller, including Callgrind attribution and footprints when applicable.
- Report reuse and fresh measurements alongside the selected scope. Preserve output and error semantics on a hit. Verify a warm exact `sim` hit and a warm single-threaded `quick` hit against fresh runs, a miss on changed inputs or fingerprint, `--no-cache` bypass, and fresh sampling for threaded cases. Measure Callgrind/perf launches and end-to-end time on repeated runs.

## Required

- [Unify build flags and workspace path remapping](/quest/m0/unified-build-flags.md) - produces path-reproducible benchmark binaries across worktrees and modes
- [Fingerprint the environment a sim count reads](/quest/m0/env-fingerprint.md) - delivers the single `m0` preload bump tracing both env and filesystem inputs

## Related

- [Diff-scoped benchmark selection and Callgrind footprint ordering](/quest/m0/diff-selection.md) - selects the benchmarks whose results are needed
- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - shares exact `sim` results across hosts in `m1`
