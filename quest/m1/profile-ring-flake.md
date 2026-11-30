# [S] The ring-overflow profile test passes under load

## Goal

`profile::linux::tests::reads_a_call_that_takes_more_samples_than_a_ring_holds` (`crates/cargo-swole/src/profile.rs`) passes on a loaded host as reliably as on a quiet one, without loosening its `(lost, filled) == (0, 0)` assertion, so it no longer fails unrelated pushes and landings.

## Plan

Decided 2026-11-29 (maintainer, `/quest-plan` closing kixel-ai/swole's `/quest-run`): ✅ plan it as its own quest in m1 and land the plan PR, the quest owning the fix (rejected: fixing it before landing the plan).

- Culprit: [kixel-ai/swole#74](https://github.com/kixel-ai/swole/pull/74), which added the test. On 2026-11-29 it failed in `just ci` on a merge of main at `0f993aa`, a merge whose own change touched only `quest/`, with `left: (0, 1)` and `right: (0, 0)`: the ring filled once while the reader drained it, losing nothing. Other agents were running `just ci` on the host at the time.
- Reproduce without loading the host: slow only the reader, for example by pinning the test to one core with `taskset` or delaying the drain, rather than running parallel copies.
- Then decide from the reproduction whether the premise or the code is wrong. If `filled` counts a wrap that `swole bench`'s real reader recovers from without losing samples, the test should assert what a user relies on. If a filled ring can lose or misorder samples, fix the reader. Never retry or widen the bound.
