# [M] Suite-wide paired bench significance when sharding across runners

## Goal

`swole bench <base>` supports sharding one selected benchmark suite across isolated runners with `--shard <index>/<total>` (1-based) so every shard derives its minimum pair count, A/A timing-floor key (`(of N)`), and Bonferroni significance (`ALPHA / N`) from the full suite's paired count `N` before sharding, measures both sides locally for its slice (including one-sided cases), and merges shard `--report` JSON files with duplicate-free complete-coverage verification.

Non-goals: pooling A/A timing floors across unlike hardware/runner classes; running base and head on different machines (each shard always measures both sides locally); requiring consumers to maintain an external shard-manifest generator script.

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#255](https://github.com/kixel-ai/swole/issues/255)):

- ✅ Configless `--shard <index>/<total>` on `swole bench` plus `swole bench --merge <shard.json>... --report <out.json>` (rejected: requiring consumers to generate an external manifest file; passing an unchecked `--suite-size` integer that cannot verify complete duplicate-free coverage).
- ✅ Deterministic round-robin partitioning over the full sorted suite (`i % total == index - 1`, covering paired, base-only, and head-only benchmarks), which balances parameterized benchmark families across runners with zero config (matching the [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177) estimate of ~50m slowest shard across 16 runners).

Implementation guidance:

- Parse `--shard <index>/<total>` on `swole bench` (`1 <= index <= total`, failing loudly on invalid syntax, out-of-range index, `total == 0`, or use with non-`bench` modes).
- After target discovery and `--benchmarks` filtering (the full selection `all_names`), compute the full suite identity: total `suite_compared` count (benchmarks present on both sides before sharding) and a digest of the full sorted selection (`suite_names_hash`, including which side each name appears on).
- Partition `all_names` round-robin (`i % total == index - 1`) for the local shard. Keep `suite_compared` as `compared` for `fewest(compared)`, `timing::key(name, own, compared)`, adaptive stopping, and `timing::judge`, so every shard uses the exact same A/A floor key and significance threshold as an unsharded run of the same selection.
- Note that a shard's local A/A store (`timing::Store`) remains keyed by the shard runner's own hardware fingerprint (`Native::label`), never pooled across unlike runners.
- Record additive shard metadata in `bench --report` JSON (`shard: { index, total, suite_compared, suite_names_hash }`, plus per-benchmark paired log ratios or timer-mismatch indicator when needed for final suite recomputation).
- Implement `swole bench --merge <shard1.json> <shard2.json>... [--report <merged.json>]`:
  - Verify all shards `1..=total` are present with no missing or duplicate indices, matching `base`, `head` (if present), `suite_compared`, and `suite_names_hash`, and that the union of reported benchmarks covers every expected case (paired, base-only, and head-only) exactly once. Fail loudly on any gap, duplicate, or suite mismatch.
  - If any benchmark had a timer mismatch (present on both sides but unpaired), recompute final suite-wide verdicts across all shards using the true total paired count, matching `bench.rs:931-945`.
  - Print the combined bench summary table and write a standard `schema_version: 1` `bench` `--report` JSON consumable by CI gates and `swole report`.
- Verify with an end-to-end fixture test that running a multi-benchmark paired suite unsharded vs split across 3 shards and merged produces identical benchmark coverage, identical A/A floor keys `(of N)`, and identical significance thresholds and verdicts (including a base-only and head-only case, plus error tests for missing shard, duplicate shard, and mismatched base/suite).

## Closes

- [#255](https://github.com/kixel-ai/swole/issues/255)
