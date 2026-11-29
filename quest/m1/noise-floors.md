# [S] Learned A/A noise floors for bench

## Goal

`swole bench <base>` reports each paired timing change beside the floor of the same benchmark's head against itself (A/A) on this host's fingerprint, so a change inside what two timings of identical code differ by, such as the layout and process effects a paired interval within one run does not span, is never reported as moved. `swole quick <base>` already learns and reports its own floors ([README](/README.md#noise-floors)).

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2):

- ✅ Defer to m1 (rejected: including in m0; dropping). Needs multi-metric series history first and eliminates arbitrary acceptance thresholds once in place.

Recommendations for the implementer:

- Reuse `crates/cargo-swole/src/noise.rs`: its store, group, and verdict types take any measure's repeated draws; `bench` records each A/A run's paired ratio's spread as a group of its own, and judges a change by the larger of its interval and the floor.
- Time the head against a second process of the same executable with the existing `paired` machinery, once per benchmark with no floor yet and once more otherwise, after [adaptive stopping](/quest/m1/adaptive-bench.md) and [the spread floor](/quest/m1/bench-spread-floor.md) settle `bench`'s per-benchmark loop.
- Annotate `bench`'s table and `--report` as `quick`'s are, and decide, with the maintainer, whether `metrics.json` (Kixel Quest's schema, bounded to 1 MiB) carries any floor.
