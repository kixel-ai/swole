# [S] Fix ETXTBSY flake on swole quick exec in tests/run.rs

## Goal

Reproduce and eliminate the root-cause writer/exec race behind `swole: cannot run crates/swole/benches/fixture.rs::borrowed: Text file busy (os error 26)` in `cargo-swole --test run`, so `just ci` stops flaking. Non-goal: masking `ETXTBSY` with exec retries or serializing the entire test suite.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ investigate and fix the post-[#182](https://github.com/kixel-ai/swole/pull/182) `ETXTBSY` flake in `m0` (rejected: closing as a one-off flake).

Implementation guidance:

- Observed on [kixel-ai/swole#198](https://github.com/kixel-ai/swole/pull/198) (after [kixel-ai/swole#182](https://github.com/kixel-ai/swole/pull/182) fixed `sim` and `bench` copies via `cp`). The exact error string `swole: cannot run crates/swole/benches/fixture.rs::borrowed: Text file busy (os error 26)` can only come from `swole quick` (`crates/cargo-swole/src/lib.rs:2182` or `crates/cargo-swole/src/heap.rs:312`), which executes `harness-target/release/deps/fixture-<hash>` directly without calling `Launch::new` or `crate::copy`.
- Note also that `crates/cargo-swole/tests/run.rs:413` shares a single `CARGO_TARGET_DIR = common::tmpdir().join("harness-target")` across 5 concurrent tests (and `tests/bench.rs:97` also shares `harness-target`), so once one test's `cargo bench` releases `.cargo-lock`, another test can spawn `cargo bench` in the same target dir while `swole quick` execs `fixture-<hash>`.
- Reproduce without loading host CPU (for example by pinning `cargo nextest run -p cargo-swole --test run` to one core with `taskset` or tracing open write fds on `fixture-*`) to determine whether the writer is a concurrent test Cargo/mbx-rustc build in shared `harness-target` or a file descriptor held inside `swole quick` itself.
- Fix the owning writer or staging boundary at the root cause (if `swole quick` itself can race with sibling forks, stage via `crate::copy` as `#182` did; if the race is concurrent `cargo bench` calls mutating shared `harness-target` in tests, build once or isolate the staging/target boundary without ballooning test compile time). Add a targeted regression test if a `swole` code path is fixed.

## Hosts

- linux - `swole quick` and Linux `ETXTBSY` on `execve`

## Closes

- [#207](https://github.com/kixel-ai/swole/issues/207)
