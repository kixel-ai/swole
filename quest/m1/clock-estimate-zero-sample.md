# [XS] Keep the estimated clock when one sample used no user time

## Goal

`swole bench`'s `estimated clock:u` is reported whenever cycles and user time were measured, however loaded the host. It is no longer dropped because one sample of the run used no user time.

## Plan

Evidence: while landing [kixel-ai/swole#73](https://github.com/kixel-ai/swole/pull/73), one `just ci` run (host load about 80 on 32 cores) failed `times_each_harness_benchmark` at `assert_eq!(alone["estimated clock:u"]["unit"], "GHz", ...)` (`crates/cargo-swole/tests/bench.rs`): the measure was absent, with `user time` spread `0.0` to 583 ns. A rerun passed.

Cause (read, not yet reproduced): `usage` in `crates/cargo-swole/src/bench.rs` takes a side's `user time` spread as the least and most of any one sample, and `Span::over` in `crates/cargo-swole/src/diagnose.rs` refuses a divisor whose least is not above zero, so one sample that a preemption or the tick split left with no user time drops the estimate for the whole run.

Recommendations: reproduce under load first. Then derive the estimate from the sides' totals (as the value already is) or from a spread that leaves out a few extreme samples, as the interval of a median does, and keep the label that it only estimates. Do not loosen the test.
