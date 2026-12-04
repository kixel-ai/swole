# [M] Emit hot functions and callers in standalone sim reports

## Goal

Standalone `swole sim` (without `<base>`) records per-benchmark hot functions (self cost across instructions, estimated cycles, and misses) with caller context in `--report` JSON, and prints a concise stdout triage summary so agents can triage large benchmark suites without running `swole inspect` per row or dumping `--all-details`.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ always emit `sim` hot functions + caller edges in `--report` (zero extra runtime cost since Callgrind profiles are already parsed) and add a concise stdout triage view (rejected: requiring `<base>` or `swole inspect` to see hot functions).

Implementation guidance:

- `callgrind.rs` already parses per-function self costs into `Counts.functions` (`lib.rs`) and `reuse.rs` already serializes them on disk, but `metrics::report` currently omits `functions` from `sim` `--report` JSON.
- Extend `callgrind.rs` to retain caller-to-callee edges and inclusive call counts from `calls=` lines (currently skipped after recording `allocating`), so an agent seeing time in `memcpy`, `malloc`, or `bn_mul_mont_nohw` immediately sees which workspace callers invoked it. Persist caller summaries in `reuse.rs` alongside `functions` (bumping only the local cache record version, leaving `sim` fingerprints untouched).
- Add additive `functions` fields to `sim` `--report` entries (keeping `schema_version` at 1), sorted hottest first by estimated cycles, with self instructions, estimated cycles, cache/branch misses, share of benchmark total, and top callers.
- Keep default stdout concise on large suites (more than 10 benchmarks) by surfacing top hot functions cleanly without exploding into `--all-details` full metric tables.
- Prove `sim` counts, fingerprints, and repeatability tests are unchanged.

## Related

- [Profile hot functions on standalone bench runs](/quest/m1/agent-profiling/bench-standalone-profile.md) - shares stdout triage presentation
- [Emit ranked single-run investigation flags in stdout and reports](/quest/m1/agent-profiling/single-run-findings.md) - surfaces findings beside hot functions
