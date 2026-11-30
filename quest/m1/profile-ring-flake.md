# [S] The ring-overflow profile test passes under load

## Goal

`profile::linux::tests::reads_a_call_that_takes_more_samples_than_a_ring_holds` (`crates/cargo-swole/src/profile.rs`) passes on a loaded host as reliably as on a quiet one, without loosening its `(lost, filled) == (0, 0)` assertion, so it no longer fails unrelated pushes and landings.

## Plan

Decided 2026-11-29 (maintainer, `/quest-plan` closing kixel-ai/swole's `/quest-run`): ✅ plan it as its own quest in m1 and land the plan PR, the quest owning the fix (rejected: fixing it before landing the plan).

- Culprit: [kixel-ai/swole#74](https://github.com/kixel-ai/swole/pull/74), which added the test. On 2026-11-29 it failed in `just ci` on a merge of main at `0f993aa`, a merge whose own change touched only `quest/`, with `left: (0, 1)` and `right: (0, 0)`: no `PERF_RECORD_LOST_SAMPLES` count, but `filled` was set once, either by a `PERF_RECORD_LOST` record or by a drain that found no room for another record, so samples may have been dropped unreported. Other agents were running `just ci` on the host at the time.
- Reproduce without loading the host: slow only the reader, for example by pinning the test to one core with `taskset` or delaying the drain, rather than running parallel copies.
- Then find from the reproduction why `filled` is set, keeping the `(0, 0)` assertion: `swole bench` fails any profile with `filled > 0` (`crates/cargo-swole/src/bench.rs`), so the test asserts what a user relies on. If an ordinary ring wrap sets `filled` though nothing was dropped, fix that detection. If the reader really falls behind, fix the reader or the ring's sizing. Never retry or widen the bound.
