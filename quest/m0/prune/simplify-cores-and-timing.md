# [M] Replace core leasing with simple flock + pin and replace A/A timing floors with 95% CI + 2% threshold

## Goal

Replace `crates/cargo-swole/src/cores.rs` (1,509 LOC of `/dev/shm` multi-core leasing, deadlock breaking, and sysfs cpufreq governor mutation/recovery) with a simple cross-process `flock` plus single-core `sched_setaffinity` (~60 LOC, no sysfs cpufreq writes), and delete A/A timing noise floors (`crates/cargo-swole/src/timing.rs`, `~/.cache/swole/noise`, and the 8x cold A/A runs in `bench.rs`), deriving paired `change.verdict` (`slower`, `faster`, or `unchanged`) directly from the 4x4 paired processes' 95% confidence interval plus a 2% practical threshold (`lower > 1.02` is `slower`, `upper < 0.98` is `faster`, else `unchanged`).

Non-goals: breaking `change.{value, lower, upper, verdict}` JSON fields in `bench --report` (which `moq`'s `bench/kuic.py` and `sh/gh/bench-report.py` read); changing `swole bench`'s 4x4 alternating paired sampling.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Replace `cores.rs` with a simple `flock` + single-core `sched_setaffinity` (~60 LOC, no sysfs cpufreq mutation), drop the 4 core-lease quests (`bench-amd-hybrid-cores`, `bench-test-core-leases`, `isolated-bench-cores`, `doctor-isolated-cores`), and close [kixel-ai/swole#124](https://github.com/kixel-ai/swole/pull/124) (rejected: keeping multi-core `/dev/shm` leasing and PR #124 while dropping only cpufreq; keeping `cores.rs` as-is). `dotfiles` never deploys the `tmpfiles.d` cpufreq rule, and `moq` already serializes `swole bench` under `bench/lock.sh`.
- ✅ Delete A/A timing floors (`timing.rs`, `~/.cache/swole/noise`, and the 8x cold A/A pass in `bench.rs`) and derive `change.verdict` directly from the paired 95% confidence interval plus a 2% practical threshold (`lower > 1.02` -> `slower`, `upper < 0.98` -> `faster`, else `unchanged`) (rejected: Bonferroni-adjusted 95% CI alone with no fixed % threshold; keeping A/A timing floors as-is). This removes hidden mutable cache state, cuts cold paired `bench` wall time by up to 9x, and keeps `moq`'s `bench/kuic.py` schema-compatible.

Implementation guidance:

- Replace `crates/cargo-swole/src/cores.rs` with a minimal Linux lock (`flock` on a user/shared lock file) and single-CPU affinity pin (`sched_setaffinity` to one eligible CPU, preferring a performance core on Intel hybrids if `cpu_core` exists, and leaving threaded benchmarks unpinned across eligible CPUs), with zero `/dev/shm` multi-core deadlock logic and zero sysfs `scaling_governor` / `energy_performance_preference` writes or recovery journals.
- Remove the `cpufreq_governor` check from `crates/cargo-swole/src/doctor.rs` and governor fields from `Native` fingerprints if no longer mutated (keep read-only governor in host description only if helpful, or drop cleanly).
- Delete `crates/cargo-swole/src/timing.rs` and remove the 8x/1x head-vs-head A/A calibration pass, `cutoff`, and `noise` fields from `bench.rs`, `metrics.rs`, and `docs/reference.md`.
- Keep `bench.rs`'s existing sequential-stopping alpha adjustment (`ALPHA = 0.05 / (CHECKPOINTS + 1)`) for both adaptive stopping and the reported `change.{lower, upper}` 95% confidence interval so stopping and verdict never disagree, and derive `change.verdict` directly from that reported interval: `slower` if `lower > 1.02`, `faster` if `upper < 0.98`, otherwise `unchanged`.
- Update `.github/workflows/check.yml`'s manual kodecs validation summary (which currently reads `change.cutoff`) to report the paired interval and verdict instead.
- Update `crates/cargo-swole/tests/bench.rs` and `tests/run.rs` (confirming concurrent `swole bench` tests serialize cleanly on the `flock` with no deadlock refusal), and verify `just ci` passes.

## Required

- [Delete bench build export/import and sharding flags](/quest/m0/prune/drop-bench-builds-and-shards.md) - deletes `shard.rs`, whose `--merge` calls `timing::judge` and tests suite-wide Bonferroni splitting

## Closes

- [#269](https://github.com/kixel-ai/swole/issues/269)
