# [S] Reuse exact sim results across the base and head of a comparison

## Goal

A local `swole sim <base>` comparison reuses an eligible exact `sim` result across the base and head sides when the executable, loaded libraries, launch parameters, and all observed inputs (including allocation-pass inputs) still match, so unchanged benchmarks run under Valgrind once instead of twice on a cold result cache while differing revisions keep both sides warm.

Non-goals: cross-side reuse in `quick` (where reusing base's native count as head's would fabricate `0.00%`); cross-worktree or cross-host reuse (owned by [sim-mbx-cache](/quest/m1/sim-mbx-cache.md)).

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#106](https://github.com/kixel-ai/swole/issues/106)):

- ✅ Reuse eligible exact `sim` results across base and head in local `swole sim <base>` (rejected: keeping `"base"` and `"head"` isolated with no cross-side reuse).
- ✅ Keep the existing 2-slot (`"base"` / `"head"`) cache files and probe the peer slot on a `Mode::Sim` miss through the same validator, keeping both records on disk so alternating between genuinely different revisions stays warm (rejected: replacing slots with an N-entry content-addressed per-benchmark store with eviction).

Culprit: [kixel-ai/swole#65](https://github.com/kixel-ai/swole/pull/65) (introduced per-slot cache filenames in `crates/cargo-swole/src/reuse.rs:324-357` and `crates/cargo-swole/src/compare.rs:47-71` without peer-slot lookup for exact `sim`).

- In `crates/cargo-swole/src/reuse.rs`, when `mode == Mode::Sim` and `self.slot` misses (`"base"` or `"head"`), inspect the peer slot (`"head"` or `"base"`) through the exact same validation path (`parts`, executable/library hashes, env vars, files, and allocation-pass observations from [reuse-alloc-inputs](/quest/m1/reuse-alloc-inputs.md)). Never cross-probe in `Mode::Quick` or for threaded/sampled results.
- Keep writing measurements to `self.slot` (and keep both slot records intact when revisions differ so repeated compares do not thrash).
- Verify with warm build artifacts, an empty result cache, and a docs-only change: count Valgrind benchmark launches separately from the CPU probe and assert an eligible case runs Valgrind once across both sides with the exact same report as `--no-cache`. Then change a setup fixture without rebuilding and verify the affected case runs again.

## Hosts

- linux - exercises `swole sim <base>` and Valgrind reuse

## Required

- [Trace and validate allocation-pass inputs before reusing cached results](/quest/m1/reuse-alloc-inputs.md) - allocation-pass inputs must be validated before cross-side reuse

## Closes

- [#106](https://github.com/kixel-ai/swole/issues/106)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - cross-host counterpart
