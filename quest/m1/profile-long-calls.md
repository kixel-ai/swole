# [S] Profile a bench benchmark whose one call fills the ring

## Goal

`swole bench <base>` names the functions behind a time change for a benchmark whose single call runs longer than about a third of a second. Today the run fails with "filled a CPU's ring buffer" after its timing already finished.

## Plan

- Found by the re-review of [#27](https://github.com/kixel-ai/swole/pull/27), where Sol and Opus both raised it, filed from the re-review in https://github.com/kixel-ai/swole/pull/66.
- Each CPU's ring holds 64 pages (`PAGES` in `crates/cargo-swole/src/profile.rs`), some 8,000 samples. The profiling loop in `crates/cargo-swole/src/bench.rs` drains the rings only between samples, and calibration never asks for fewer than one call a sample. So one call that takes more samples than the ring holds fills it, and `samples.filled > 0` fails the whole run.
- Recommended: drain the rings while a sample runs, for example from a thread polling the ring's descriptors, so a ring fills only when the drain falls behind. That keeps the ring inside the per-user locked-memory limit that `PAGES` was sized under. Sizing the ring from the call's length would hit that limit on long calls.
- Check with a fixture benchmark whose call spins for one second under `bench <base>` on a host that grants sampling.

## Hosts

- linux - perf sampling is Linux-only
