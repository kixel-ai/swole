# [XS] Stop the hardware fixture's native time-stamp check from flaking

## Goal

`crates/swole/benches/hardware.rs`'s `drawn` setup no longer fails `just ci` natively with "the time-stamp counter went back". It failed once in `cargo test -p swole --bench hardware` on azure-x64 (Intel Xeon 6973P-C VM with `constant_tsc`, `nonstop_tsc`, `tsc_reliable`), and a rerun of the same tree passed. It was found while validating [kixel-ai/swole#363](https://github.com/kixel-ai/swole/pull/363).

## Plan

The assertion `rdtscp() > rdtsc()` reads two instructions back to back. Natively the thread can migrate between them, and per-vCPU TSC offsets in a VM can then make the second read smaller. First reproduce it without loading the host: pin the bench to two cores with `taskset` and inject a yield between the reads. Then keep the ordering check only where it is a real invariant. Under `sim`, SwoleSim's pinned clock must advance between the two reads, and that is the property the fixture guards. Natively, either drop the check or read both on one pinned core.

## Hosts

- linux - x86_64 time-stamp counter
