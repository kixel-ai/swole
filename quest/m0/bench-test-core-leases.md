# [S] Bound concurrent live core leases in cargo-swole's bench integration tests

## Goal

`cargo-swole`'s `tests/bench.rs` integration suite no longer triggers `cores.rs`'s all-core deadlock refusal during concurrent `just ci` runs on shared or non-SMT hosts, while keeping `cores.rs`'s production deadlock refusal intact and covered by direct unit tests.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#269](https://github.com/kixel-ai/swole/issues/269)):

- ✅ Fix the `tests/bench.rs` core-lease deadlock flake in `m0` (rejected: deferring to `m1`; leaving the flake and rerunning `just ci`).

Implementation guidance:

- `crates/cargo-swole/tests/bench.rs` runs 7 `#[test]` functions in parallel under `just test`, each spawning `swole bench`. On non-SMT hosts (1 CPU per physical core), `bench.rs:526` calls `Reservation::spread()` for every benchmark before narrowing, which waits for a second physical core (`cores.rs:214`). When concurrent `just ci` runs together lease every physical core, `cores.rs:238-246` intentionally aborts the last waiter in the cycle, flaking `just ci` and pre-push hooks even on empty claim commits.
- Keep `cores.rs`'s production deadlock refusal and host-wide `/dev/shm/swole` coordination completely unchanged (and keep its direct unit tests covering the waiter-cycle refusal without saturating real host cores).
- Bound how many live `/dev/shm/swole` core leases `tests/bench.rs` holds concurrently across both parallel test threads within one `cargo test` process and concurrent `just ci` invocations (for example, serialize the live `swole bench` test cases in `tests/bench.rs` behind a single shared test lock so a `just ci` run holds at most one core lease at a time, and check whether non-timing plumbing tests like build-saving refusal need a live timing lease at all).
- Verify by running `tests/bench.rs` concurrently alongside another `swole bench` run (and under a constrained CPU affinity mask such as `taskset -c 0,1` with 2 single-thread CPUs) without triggering the deadlock refusal, and confirm `just ci` passes cleanly.

## Closes

- [#269](https://github.com/kixel-ai/swole/issues/269)
