# [M] Delete scaling curve fitting, swole bisect, and alloc_profile histograms

## Goal

Remove Big-O complexity class fitting (`crates/cargo-swole/src/scaling.rs`, `crates/cargo-swole/tests/scaling.rs`), the `swole bisect` subcommand (`crates/cargo-swole/src/bisect.rs`, `crates/cargo-swole/tests/bisect.rs`), and `alloc_profile` (`size_histogram`, `realloc_growth_count`, `realloc_moved_count`) from the allocation interposer, runner, `--report` JSON, tests, and documentation.

Non-goals: removing core heap allocation measures (`alloc_count`, `alloc_bytes`, `peak_live_bytes`, `retained_bytes`, `setup_bytes`), Callgrind `alloc_sites`, or `--benchmarks` / `--allow-missing` (which Kixel Quest uses for CI bisection).

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Delete `scaling.rs` (1,245 LOC), `bisect.rs` (893 LOC), and `alloc_profile` histograms/realloc move counts (rejected: keeping `swole bisect`; keeping `alloc_profile`; keeping all three). None have internal consumers: Kixel Quest bisects via GitHub Actions `--benchmarks`, and `git bisect run` covers local bisection.

Implementation guidance:

- Delete `crates/cargo-swole/src/scaling.rs`, `crates/cargo-swole/tests/scaling.rs`, `crates/cargo-swole/src/bisect.rs`, and `crates/cargo-swole/tests/bisect.rs`.
- Remove `bisect` CLI dispatch and `USAGE`, and remove `scaling` table/report generation from `lib.rs`, `compare.rs`, `bench.rs`, `metrics.rs`, and `diagnose.rs` (`quadratic-scaling`).
- Remove `size_histogram`, `realloc_growth_count`, and `realloc_moved_count` collection and reporting from `crates/cargo-swole/allocs.rs`, `interpose.rs`, `src/heap.rs`, `src/swolesim/heap.rs`, `crates/swole/src/heap.rs`, `src/metrics.rs`, and `src/diagnose.rs` (`tiny-allocs`, `realloc-moves`), keeping `alloc_count`, `alloc_bytes`, `peak_live_bytes`, `retained_bytes`, `setup_bytes`, and `alloc_sites` intact.
- Update `README.md`, `docs/reference.md`, and `docs/agent-workflow.md`, and verify `just ci` passes.
