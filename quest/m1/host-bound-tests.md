# [S] Make two tests that fail on fedora pass there

## Goal

`just ci` passes on fedora (AMD IBS, `perf_event_paranoid -1`), where swole's tests also run. At `8fb0079` on main two tests there fail, so a push from that host needs `--no-verify`.

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#74](https://github.com/kixel-ai/swole/pull/74)): ✅ keep this follow-up (rejected: drop).

- Found while landing the profile-long-calls quest, which touches neither: both fail the same on main.
- `counts_with_perf_counters_what_valgrind_does` in `crates/cargo-swole/tests/run.rs` finds `spawned[1000]` at 12558 instructions natively against 13034 under Valgrind.
- `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count`, also in `tests/run.rs`, compares a report that differs from the expected one.
- Reproduce each on fedora, find whether the test's premise or the code is wrong, and fix that root cause, never with a looser bound or a skip.
- Not owned by [topdown-share-sum](/quest/m1/topdown-share-sum.md) (topdown shares past the slots) or by https://github.com/kixel-ai/swole/pull/80 (the `estimated clock` flake is fixed by https://github.com/kixel-ai/swole/pull/81; its follow-up quest names other gaps).

## Hosts

- linux - the failures reproduce on fedora, an AMD IBS host
