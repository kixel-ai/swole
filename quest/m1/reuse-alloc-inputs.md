# [S] Trace and validate allocation-pass inputs before reusing cached results

## Goal

Inputs observed during the shimmed allocation pass (`heap.so` in `sim` and `quick`) are traced and validated alongside the counting pass before reusing a cached benchmark result, and any result whose allocation-pass inputs cannot be validated is measured again, so a fixture read only during the allocation pass cannot serve stale `setup_bytes` or allocation counts.

Non-goals: tracing `bench`'s unshimmed heap pass (`heap-threads.so` or macOS `interpose.rs`), since `bench` never reuses results.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#105](https://github.com/kixel-ai/swole/issues/105)): ✅ trace and validate shimmed allocation-pass inputs before reuse (rejected: leaving the gap documented in `README.md#reuse`).

Culprit: [kixel-ai/swole#65](https://github.com/kixel-ai/swole/pull/65) (local reuse cached `found.allocs` without validating the allocation pass's inputs) and [kixel-ai/swole#95](https://github.com/kixel-ai/swole/pull/95) (`setup_bytes` made setup-only allocation reads visible in cached results).

- `crates/cargo-swole/build.rs` already compiles `trace.rs` into `heap.so` (`--cfg=heap`, without `--cfg=threads`), so the preload records env/file/process/socket reads once `SWOLE_INPUTS` is set.
- In `heap::once` (`crates/cargo-swole/src/heap.rs:138-190`), when running a shimmed pass (`pass.padded == true`, loading `heap.so`), set `SWOLE_INPUTS` (`inputs::DIR`) to the pass directory, spawn the child so `child.id()` is captured, read `inputs::Trace::read(dir, &[&pid], &job.label)?`, and return the trace so `crates/cargo-swole/src/lib.rs:1469-1473` merges it into `Found::inputs` before `reuse::prepare()` runs. Also scrub `SWOLE_INPUTS` from the inherited environment when not tracing.
- Verify that `heap.so` itself produces zero spurious trace entries so clean benchmarks keep `env = None`.
- Update `README.md#reuse` to remove the documented allocation-pass reuse gap.
- Add an integration test with a benchmark whose setup reads an allocation size from a fixture only during the heap pass (`SWOLE_HEAP`), warms the cache, edits the fixture without rebuilding, and checks that `setup_bytes` matches a fresh `--no-cache` run.

## Hosts

- linux - exercises shimmed `heap.so` and `SWOLE_INPUTS` tracing

## Closes

- [#105](https://github.com/kixel-ai/swole/issues/105)

## Related

- [Reuse exact sim results across base and head](/quest/m1/reuse-compare-sim.md) - depends on sound allocation-pass reuse
- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - uploads the same validated observations
