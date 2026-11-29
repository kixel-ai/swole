# [XS] Deflake times_each_harness_benchmark's estimated clock

## Goal

`crates/cargo-swole/tests/bench.rs::times_each_harness_benchmark` passes every run on a host whose perf group counts `cycles:u` without `ref-cycles:u`, instead of failing about one run in two.

## Plan

Found while landing [scaling](/README.md#scaling): on a host with no `ref-cycles:u` pass, `alone` sometimes lacks `estimated clock:u` (its `user time` interval then reaches `0`, so `Measure::over` in `diagnose.rs` gives no clock) and the test asserts it is there. The same commit passed once and failed once. Fix the root cause, a user time whose interval spans zero estimating no clock, rather than loosening the assertion: either the derivation or what the test expects of a one-benchmark run's rusage.
