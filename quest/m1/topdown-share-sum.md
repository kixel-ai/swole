# [S] Topdown shares that sum past the slots

## Goal

`swole bench`'s topdown shares of one call (retiring, bad speculation, frontend bound, backend bound, SMT contention) never sum to more than the slots they divide, on a quiet host or a loaded one. `times_each_harness_benchmark`'s `(least..=100.5)` bound holds without being loosened. A share that can still move under contention is labeled as such, never reported as exact.

## Plan

Decided 2026-11-29 (maintainer, `/quest-plan` closing kixel-ai/swole's `/quest-run`): ✅ plan it as its own quest beside [bench-spread-floor](/quest/m1/bench-spread-floor.md) (rejected: folding it into that quest, whose cause is CPU leases; waiting until it recurs).

Evidence: while landing [kixel-ai/swole#51](https://github.com/kixel-ai/swole/pull/51), one `just ci` run failed `times_each_harness_benchmark` (crates/cargo-swole/tests/bench.rs) because the `unstable[8000]` call's topdown shares summed to 100.78%. A rerun and a full rerun passed. Many agents were running `just ci` on the host at the time (load around 22). The test's comment budgets the window's edges at about 0.1% of the shares for that call, since each event of a group is read a few cycles apart. 0.78% is far past that.

Recommendations:

- Reproduce it first, under the load concurrent swole runs produce, and record the per-event counts of a failing sample.
- Find where the excess enters: reads of one group that a preemption separates, a share from a different sample than its slots, or rounding in how shares are combined.
- Fix it at that root, for example by reading each group in one `PERF_FORMAT_GROUP` read, or by taking every share from the same sample as its slots.
- If some skew is inherent to the counters, label those shares as able to move rather than widening the test's bound.
