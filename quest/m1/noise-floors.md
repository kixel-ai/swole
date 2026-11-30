# [S] Learned A/A noise floors for bench

## Goal

`swole bench <base>` reports each paired timing change beside the floor of the same benchmark's head against itself (A/A) on this host's fingerprint, so a change inside what two timings of identical code differ by, such as the layout and process effects a paired interval within one run does not span, is never reported as moved. `swole quick <base>` already learns and reports its own floors ([README](/README.md#noise-floors)).

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2):

- ✅ Defer to m1 (rejected: including in m0; dropping). Needs multi-metric series history first and eliminates arbitrary acceptance thresholds once in place.

Decided 2026-11-29 (maintainer, [kixel-ai/swole#77](https://github.com/kixel-ai/swole/pull/77)):

- ✅ `quick`'s floors judge a change only against groups within `SCALE` of the pair's mean, on that mean (rejected: plain absolute spread; a scaled floor with the reviewer's fixes; `/quest-advise`).
- ✅ `bench`'s A/A floors are this quest, which waits for [adaptive stopping](/quest/m1/adaptive-bench.md) and [the spread floor](/quest/m1/bench-spread-floor.md) (rejected: landing them in #77).
- ✅ Floors stay out of `metrics.json`, and live in `--report` (rejected: a floor beside each headline sample).

Recommendations for the implementer:

- Reuse `crates/cargo-swole/src/noise.rs`: its store, groups, lock, series key, and verdict take any measure's repeated draws; `bench` records each A/A run's paired ratio's spread as a group of its own, and judges a change by the larger of its interval and the floor.
- Time the head against a second process of the same executable with the existing `paired` machinery, once per benchmark with no floor yet and once more otherwise, for only the benchmarks that need it, as `quick` does.
- Annotate `bench`'s table and `--report` as `quick`'s are.

## Required

- [Adaptive early-stopping budget for swole bench](/quest/m1/adaptive-bench.md) - rewrites `bench`'s per-benchmark loop an A/A pair joins
- [Start a benchmark on more than one CPU while other runs lease the rest](/quest/m1/bench-spread-floor.md) - the other rewrite of that loop
