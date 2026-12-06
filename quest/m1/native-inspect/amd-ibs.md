# [M] Ship latency-weighted swole inspect --native on AMD IBS

## Goal

`swole inspect --native <bench>` runs on AMD Zen hosts by decoding raw `PERF_SAMPLE_RAW` `IbsOpData` samples and weighting each by tag-to-complete latency, using a sample count grounded in repeated weighted runs and labels settled with the maintainer (cycle shares vs sampled-latency diagnostic), removing the AMD refusal added in Intel PEBS. Non-goal: miss events or labeling unvalidated latency weights as exact cycle shares.

## Plan

Decided 2026-12-04 (maintainer, [kixel-ai/swole#193](https://github.com/kixel-ai/swole/pull/193#issuecomment-7416889549)): ✅ follow Intel PEBS with AMD IBS `swole inspect --native` after repeated latency-weighted runs set sample count and settle whether weights show as cycle shares or a latency diagnostic; no miss events in v1 (rejected: unweighted AMD `cycles:pp`, which tracks op mix; shipping miss events).

Implementation guidance (see [docs/native-inspect.md](/docs/native-inspect.md)):

- First run repeated latency-weighted measurements on AMD Zen 5 (synthetic DRAM-chase, dependent-`div`, and `rind` benchmarks, under quiet and busy SMT) to determine the default sample count and bring the labeling choice ("share of sampled latency" diagnostic vs "share of cycles", given overlapping dependent ops inherit stall latency) to the maintainer before finalizing output labels.
- Extend `profile.rs` (currently hardcoded to `MOST_RECORD = 32` for `IP | TID | PERIOD` at `profile.rs:1032`) to request and decode `PERF_SAMPLE_RAW` for `ibs_op`, computing tag-to-complete weight (`tag_to_retire - comp_to_retire` from `IbsOpData` bits `31:16` and `15:0`) before aggregating by IP, keeping Intel period weighting separate.
- Validate raw record layouts/lengths and fail loud on undecodable, lost, throttled, or zero-total-weight data rather than silently falling back to sample period.
- Keep whole-CPU sampling (requiring `perf_event_paranoid <= 0` or `CAP_PERFMON`, consistent with Intel PEBS and `bench`) and label instruction shares as able to move with SMT siblings and host load.
- Remove the `ibs_op` refusal from [Intel PEBS](/quest/m1/native-inspect/intel-pebs.md) and verify on Zen 5 that a synthetic DRAM-chase loop puts most weight on the missing load, plus unit tests for raw `IbsOpData` decoding and malformed/empty record rejection.

## Hosts

- linux - requires Linux perf AMD IBS op sampling (`ibs_op`) and `objdump`

## Required

- [Ship cycles-only swole inspect --native on Intel PEBS](/quest/m1/native-inspect/intel-pebs.md) - adds the `--native` CLI, line rollup, and annotated `objdump` views

## Closes

- [#211](https://github.com/kixel-ai/swole/issues/211)

## Related

- [Audit AMD bench hot-function table for cross-function stall misattribution](/quest/m1/native-inspect/amd-bench-attribution-audit.md) - shares AMD IBS latency-weighting analysis
