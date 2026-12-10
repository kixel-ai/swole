# [S] Bound concurrent live core leases across cargo-swole's bench integration tests

## Goal

`cargo-swole`'s Linux integration tests that spawn live `swole bench` (across both `tests/bench.rs` and `tests/run.rs`) no longer trigger `cores.rs`'s all-core deadlock refusal during concurrent `just ci` runs on shared or non-SMT hosts, while keeping `cores.rs`'s production deadlock refusal intact and covered by direct unit tests.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#269](https://github.com/kixel-ai/swole/issues/269)):

- ✅ Fix the `bench` integration test core-lease deadlock flake in `m0` (rejected: deferring to `m1`; leaving the flake and rerunning `just ci`).

Implementation guidance:

- Both `crates/cargo-swole/tests/bench.rs` (7 parallel `#[test]` functions) and `crates/cargo-swole/tests/run.rs` (e.g. lines 763, 2685, 2711, 3099) spawn live `swole bench` in parallel under `just test`. On non-SMT hosts (1 CPU per physical core), `bench.rs:526` calls `Reservation::spread()` for every benchmark before narrowing, which waits for a second physical core (`cores.rs:214`). When concurrent `just ci` runs together lease every physical core, `cores.rs:238-246` intentionally aborts the last waiter in the cycle, flaking `just ci` and pre-push hooks even on empty claim commits.
- Keep `cores.rs`'s production deadlock refusal and host-wide `/dev/shm/swole` coordination completely unchanged (and keep its direct unit tests covering the waiter-cycle refusal without saturating real host cores).
- Serialize live Linux `swole bench` launches across BOTH `tests/bench.rs` and `tests/run.rs` and across concurrent `just ci` invocations using one shared cross-process test lock (for example an OFD/flock lock file in a shared test lock location, acquired around live `swole bench` invocations in `tests/common`), and skip live core leases in tests that only check build-saving/CLI refusals before timing.
- Note on coexistence with an outside `swole bench` CLI run: with production deadlock refusal intact, two independent live `swole bench` processes on 2 non-SMT CPUs (`taskset -c 0,1`) are designed to abort one waiter in `Reservation::spread()` unless pinned to 1 CPU (`candidates.len() < 2`). The cross-process test lock guarantees concurrent `just ci` invocations (covering both `tests/bench.rs` and `tests/run.rs`) hold at most one live bench run at a time, so concurrent `just ci` runs pass even under `taskset -c 0,1`, and `just ci` coexists with an outside `swole bench` run on any host with at least 3 single-thread CPUs (or with single-threaded tests pinned to 1 CPU where appropriate).
- Verify by running `tests/bench.rs` and `tests/run.rs` concurrently across two simultaneous `cargo test` processes under `taskset -c 0,1` (confirming no deadlock refusal), verifying coexistence alongside an outside `swole bench` run when spare CPUs exist (e.g. 3 single-thread CPUs), and confirming `just ci` passes cleanly.

## Closes

- [#269](https://github.com/kixel-ai/swole/issues/269)

## Related

- [Collapse cargo-swole test and wrapper binary targets](/quest/m0/ci-collapse-targets.md) - merges `tests/bench.rs` and `tests/run.rs` into one integration test binary
