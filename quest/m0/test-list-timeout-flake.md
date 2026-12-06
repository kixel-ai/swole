# [XS] Give swole test binary listing its own timeout floor

## Goal

`swole test`'s binary `--list` phase uses a documented timeout floor independent of short per-test `--timeout` values (e.g. `timeout.max(30s)`), eliminating recurring macOS CI flakes on `chains_the_configured_runner_and_signals_through_it` and preventing `--cross`/`simctl` runs with tight per-test timeouts from timing out before any test runs. Non-goal: removing the finite deadline on a hung runner during `--list`.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ give `list()` its own fixed timeout floor (e.g. `timeout.max(30s)`), documented in `USAGE`, while keeping `--timeout` strictly for per-test runs (rejected: keeping `--timeout` governing both listing and tests and only bumping `tests/test.rs` to `--timeout 10s`).

Implementation guidance:

- Update `list()` in `crates/cargo-swole/src/test.rs:1404` to bound binary listing by `run.options.timeout.max(LIST_TIMEOUT_FLOOR)` (30 s, keeping `--timeout` if the user asks for something longer such as the 60 s default) and document this in `USAGE` and `README.md`.
- Keep `chains_the_configured_runner_and_signals_through_it` (`crates/cargo-swole/tests/test.rs:484`) at `--timeout 2s` so `b_hangs` still verifies short per-test termination.
- Add a test confirming that a configured runner whose `--list` exceeds a short `--timeout` (e.g. a 1 s listing under `--timeout 200ms`) still succeeds when under the listing floor, while a test that hangs past `--timeout` still times out, and verify a listing that exceeds the listing budget still fails loudly (using an internal/test seam or unit check so tests stay fast).

## Closes

- [#153](https://github.com/kixel-ai/swole/issues/153)
