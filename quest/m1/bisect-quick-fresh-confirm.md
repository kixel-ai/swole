# [XS] Take fresh native measurements when quick bisect confirms a culprit

## Goal

During `swole bisect --mode quick` final confirmation, both the putative culprit commit and its predecessor run fresh native measurements (`no_cache = true`), even when the local result cache is warm, so confirmation never reuses a cached count or prints a fake zero-width spread from an earlier probe.

Non-goals: disabling local result reuse during bisect's binary-search midpoint probes; changing `sim` bisect (which skips confirmation because single-threaded `sim` counts repeat bit-exactly).

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#112](https://github.com/kixel-ai/swole/issues/112)): ✅ force `no_cache = true` on `Mode::Quick` confirmation probes with an end-to-end test (rejected: leaving quick confirmation reusing cached counts).

Culprit: [kixel-ai/swole#76](https://github.com/kixel-ai/swole/pull/76) (`crates/cargo-swole/src/bisect.rs:206-224` confirmed `Mode::Quick` culprits using the same `probe` closure with `no_cache == false`, unlike `crates/cargo-swole/src/compare.rs:90-93` which sets `no_cache = true` for `quick` recounts).

- In `crates/cargo-swole/src/bisect.rs:206-224`, pass an `Options` clone with `no_cache = true` when measuring `first - 1` and `first` during confirmation so both commits execute fresh native runs and do not overwrite or reuse cached records.
- Extend `crates/cargo-swole/tests/bisect.rs` with a `quick`-mode test (gated where host perf counters are available, or verifying `no_cache = true` propagation deterministically alongside the host perf test) that checks neither confirmation step logs `[reused]` and both launch the benchmark fresh.

## Hosts

- linux - `swole bisect --mode quick` uses Linux perf counters

## Closes

- [#112](https://github.com/kixel-ai/swole/issues/112)
