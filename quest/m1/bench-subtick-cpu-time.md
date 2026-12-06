# [XS] Include zero-tick samples in Unix bench user and system time spreads

## Goal

Paired `swole bench` on Linux and macOS includes `0`-tick samples in `user time` and `system time` spreads (matching Windows), so sub-tick samples report `within spread` rather than false `-100.00% (beyond spread)` changes and `estimated clock:u` drops honestly when `user time` spans zero. Non-goal: fabricating sub-tick precision, omitting raw values, or detecting per-OS tick rates to hide percentage columns.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ include `0`-tick samples in `user time` and `system time` spreads on Linux and macOS (matching Windows at `bench.rs:1029`), letting `estimated clock:u` drop honestly when `user time` spans zero (rejected: marking sub-tick CPU-time deltas as explicitly unmeasurable with per-OS tick detection).

Implementation guidance:

- In `crates/cargo-swole/src/bench.rs:1009-1069`, remove the Unix-only exclusion of `0` samples (`if used.user_ns > 0 || zero`, `if used.system_ns > 0 || zero`) so zero-tick observations enter `user time` and `system time` spreads identically across Linux, macOS, and Windows.
- Verify `diagnose.rs:154-161` (`estimated clock:u` via `Span::over` at `diagnose.rs:38-45`) handles a `0.0` lower bound cleanly by omitting `estimated clock:u` rather than dividing by zero or producing an overconfident interval.
- Update the existing unit test at `crates/cargo-swole/src/bench.rs:3047-3056` and add paired comparison tests covering overlapping zero/one-tick samples (e.g. `[0, 0, 1 tick]` vs `[0, 0, 0]`, which read `within spread` once zeros are retained), swapped baselines, and disjoint multi-tick / all-nonzero regressions (which still flag `beyond spread`).

## Closes

- [#152](https://github.com/kixel-ai/swole/issues/152)
