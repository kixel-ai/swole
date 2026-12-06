# [XS] Make cached swole test batch membership independent of --jobs

## Goal

When `swole test` caching is enabled, `batches()` partitions each test binary's tests deterministically independent of `--jobs` (keeping `--jobs` for worker dispatch concurrency only), so hosts with different CPU core counts or explicit `--jobs` flags share passing batches through local cache and `mbx-cache`. Non-goal: extracting per-test passes out of batch-level isolation and input records.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ decouple cache-eligible batch membership from `--jobs` in `m1/test/` so cross-host `mbx-cache` sharing works across hosts with different core counts (rejected: leaving batch keys tied to core count).

Culprit: [kixel-ai/swole#168](https://github.com/kixel-ai/swole/pull/168) keyed cached batches by each batch's exact test list (`cache.rs:374-385`) while `batches()` (`test.rs:1481-1504`) still split tests into `jobs.min(tests.len())` chunks where `jobs` defaults to `available_parallelism()`.

Implementation guidance:

- Update `batches()` (called at `crates/cargo-swole/src/test.rs:521` and `replay()` at `test.rs:654`) so that deterministic batching is gated on each binary's actual cache eligibility (`digests[binary].is_some()`, rather than `options.caches()` globally, so Linux binaries with configured runners like QEMU or SDE keep `jobs`-based batching and do not spawn extra runner invocations under `--jobs 1`).
- For cache-eligible binaries, partition the sorted test list with a fixed shard count independent of `jobs` (for example `16.min(tests.len())` or `32.min(tests.len())`, matching `batches()`'s current round-robin `step_by(count)` sharding so a 12-test slow integration binary still runs in 12 parallel batches on cold runs rather than collapsing to one serial batch).
- Keep effective capabilities, timeout, selection, and shuffle constraints in the cache identity.
- Update `crates/cargo-swole/tests/test.rs:1012` as needed and add a regression test proving a suite run with `--jobs 1` replays 100% of batches on a subsequent run with `--jobs 4` (and vice versa), while editing one fixture invalidates only the affected batch.

## Closes

- [#171](https://github.com/kixel-ai/swole/issues/171)
