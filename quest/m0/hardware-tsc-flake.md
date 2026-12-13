# [XS] Stop the hardware fixture's native time-stamp check from flaking

## Goal

`crates/swole/benches/hardware.rs`'s `drawn` setup no longer fails `just ci` natively with "the time-stamp counter went back". It failed once in `cargo test -p swole --bench hardware` on azure-x64 (Intel Xeon 6973P-C VM with `constant_tsc`, `nonstop_tsc`, `tsc_reliable`), and a rerun of the same tree passed. It was found while validating [kixel-ai/swole#363](https://github.com/kixel-ai/swole/pull/363).

## Plan

The fixture compares a raw RDTSC timestamp with `timestamp ^ TSC_AUX` from its RDTSCP helper. A nonzero CPU identifier can reverse that comparison even on one core. Reproduce it with fixed inputs, for example, timestamps 64 and 96 with AUX 64 yield 64 and 32. Return the timestamp and AUX separately, compare the raw counters, then mix AUX into the spin count so the benchmark still exercises both outputs. Verify the native fixture and the repeatability of its counts under `sim`.

## Hosts

- linux - x86_64 time-stamp counter
