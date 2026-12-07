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
- Partition `all_names` round-robin (`i % total == index - 1`) for the local shard. Keep `suite_compared` as `compared` throughout the shard run: in `fewest(compared)`, `timing::key(name, own, compared)`, adaptive stopping, in-loop `timing::judge`, and the final re-judge pass at `bench.rs:931-944` (never recounting `paired_count` from only the shard's local `times`, which would loosen the threshold to `ALPHA / (N / total)`).
- Note that a shard's local A/A store (`timing::Store`) remains keyed by the shard runner's own hardware fingerprint (`Native::label`), never pooled across unlike runners.
- Record additive shard metadata in `bench --report` JSON (`shard: { index, total, suite_compared, suite_names_hash }`, the measured head snapshot identity such as the git tree/working-tree snapshot hash, per-side host fingerprints, and per-benchmark paired log ratios / timer-mismatch status needed for suite-wide recomputation).
- Implement `swole bench --merge <shard1.json> <shard2.json>... [--report <merged.json>]`:
  - Verify all shards `1..=total` are present with no missing or duplicate indices; require every shard to carry matching `base`, measured head snapshot identity (rejecting missing or mismatched head snapshots), `suite_compared`, `suite_names_hash`, and matching per-side host fingerprints (`fingerprint` and `base_fingerprint`, failing loudly if shards ran on unlike CPU/runner classes). Verify that the union of reported benchmarks covers every expected case (paired, base-only, and head-only) exactly once. Fail loudly on any gap, duplicate, or mismatch.
  - Always recompute final suite-wide verdicts and intervals across all merged benchmarks using the true total paired count across all shards (`bench.rs:931-945`) from each benchmark's recorded ratios and A/A floor, handling both matching timers and timer mismatches identically to an unsharded run.
  - Print the combined bench summary table and emit the merged report through the existing bench report writer (`BENCH_SCHEMA_VERSION = 2` in `crates/cargo-swole/src/metrics.rs`), carrying the verified head snapshot and host fingerprints so CI gates and `swole report` read it identically to an unsharded `bench --report`.
- Verify with an end-to-end fixture test comparing an unsharded run against a 3-shard merged run: assert identical benchmark coverage (including base-only and head-only cases), identical A/A floor keys `(of N)`, identical `ALPHA / N` significance scaling, and identical verdicts on deterministic self-timed (`Timer::Own`) fixtures with fixed durations (avoiding flaky assertions on live wall-clock variance). Also add error tests for missing shard, duplicate shard, mismatched head snapshot, mismatched host fingerprint, and mismatched suite digest.

## Closes

- [#255](https://github.com/kixel-ai/swole/issues/255)
