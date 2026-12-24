# [M] Fix paired bench A/A false verdicts on hosted runners

## Goal

A paired `swole bench <base>` run on identical sources (A/A) emits zero false `slower` (or `faster`) verdicts on hosted Linux runners, so agents and nightly gates (such as `moq-dev/kodecs`) can trust `bench` verdicts without chasing noise.

Non-goals: raising the 2% verdict cutoff to mask real bias; turning `bench` into a deterministic simulator (`sim` owns exact repeatability).

## Plan

Decided 2026-12-23 (maintainer, `/quest-plan`): ✅ diagnose and fix the root cause of [kixel-ai/swole#434](https://github.com/kixel-ai/swole/issues/434) before the public announcement so `bench` verdicts remain trustworthy on hosted runners (rejected: dropping; widening the cutoff).

Implementation guidance:

- Reproduce or inspect the failure artifacts from [kixel-ai/swole#434](https://github.com/kixel-ai/swole/issues/434) (`moq-dev/kodecs` run `51308499687`: 3 `slower` up to `+15.8%` and 2 `faster` out of 441 identical-source cases on `ubuntu-latest` across EPYC and Xeon hosts).
- Baseline: `swole bench <base>` already launches four fresh processes per side (`Process::replicas` in `crates/cargo-swole/src/bench.rs`), pairs every base process with every head process, and runs a fresh executable copy per process (`docs/reference.md` documents 5–15% single-process layout outliers). The `kodecs` A/A run still produced 3 `slower` verdicts (up to `+15.8%`) and 2 `faster` with that 4-replica pairing active.
- First separate build-artifact divergence from per-process / host-scheduling effects: check whether base and head executables compiled in `compare.rs` are byte-identical on identical sources (and consider recording executable digest equality or mismatch in `bench`'s `--report` / diagnostics so future A/A investigations immediately distinguish build drift from runtime variance).
- Fix the root cause in `crates/cargo-swole/src/bench.rs` (and `compare.rs` if build-side):
  - If the drift is build-induced (e.g., non-deterministic symbols, paths, or profile differences between base and head), eliminate the build difference.
  - If the drift is per-process or host-level (e.g., between-process variance or 5–15% layout/CPU-placement outliers that the current 4-replica paired estimator understates), account for between-process variance directly (for instance, computing confidence intervals over process-level replicates rather than treating samples within a process as independent, or scaling/randomizing replicas) and withhold a directional verdict (`unresolved`) when between-process variance dominates rather than emitting a confident `slower`/`faster` verdict.
- Verify with an A/A test reproducing the failure mode (and a broken variant check) plus a real A/A paired run confirming zero false verdicts.

## Closes

- [#434](https://github.com/kixel-ai/swole/issues/434)

## Related

- [moq-dev/kodecs `quest/m2/bench-gate.md`](https://github.com/moq-dev/kodecs/blob/main/quest/m2/bench-gate.md) - blocked on zero A/A false verdicts
- [kixel-ai/swole#397](https://github.com/kixel-ai/swole/pull/397) - prior paired bench build/launch bias fix
- [announce-swole](/quest/m2/announce-swole.md)
