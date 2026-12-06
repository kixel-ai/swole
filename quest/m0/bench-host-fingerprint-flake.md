# [S] Fix bench host fingerprint drift between back-to-back runs

## Goal

Identify and fix what moved `Native::describe()` between back-to-back `swole bench` runs on a loaded hybrid host so `swole bench` keeps a stable host fingerprint (and A/A noise-floor key) and `tests/bench.rs::pairs_a_base_commit_with_the_working_tree` stops flaking in `just ci`, while surfacing both runs' stderr on mismatch. Non-goal: hiding genuine host or counter-set changes from the fingerprint, masking probe flakes with blind retries, or weakening the host-fingerprint assertion.

## Plan

Decided 2026-12-06 (maintainer, `/quest-import`): ✅ investigate and fix the `bench` host-fingerprint flake in `m0` so `just ci` stops flaking and `bench` keeps a stable host fingerprint and A/A noise-floor key (rejected: closing as a one-off flake; dropping).

Culprit: `Native::probe` (`crates/cargo-swole/src/bench.rs:147`, introduced in `3fee3c1`) runs `Perf::fit`'s ~40 short `trial()` loops (`crates/cargo-swole/src/perf.rs:356-493, 1701-1732`) pinned to the whole PMU CPU set (`pmu.cpus`) before `cores::reserve` (`crates/cargo-swole/src/bench.rs:314`) leases an exclusive core, and `tests/bench.rs:678` asserts `report["host"] == head_report["host"]` without capturing or printing both runs' stderr on failure.

Implementation guidance:

- First confirm which line of `Native::describe()` (`crates/cargo-swole/src/fingerprint.rs:599-625`) can move between two runs on a hybrid Linux host (observed on Intel Core Ultra 7 270K with `kernel.perf_event_paranoid = -1` under parallel swole sessions):
  - `Perf::fit` (`perf.rs:380-493`): `slots` (`PMU: ... N general-purpose counters`), packed `pass` groups, or `absent` (e.g. `topdown`) shifting when a short `trial()` loop sees `running != enabled` or `running == 0` under concurrent PMU activity or preemption on an unleased CPU.
  - `governor` (`cores.rs:322, 745-830`): two runs leasing different cores whose cpufreq governors differ (or where another run's journal/policy state differs).
  - Verify whether `model()` (`/proc/cpuinfo`), `libc`, or `cpus` can vary across runs on hybrid hosts.
- Reproduce without loading host CPU (for example by inspecting `Native::describe()` under targeted counter contention on one pinned core or simulated sysfs/PMU states).
- Fix the root cause cleanly without breaking `swole doctor` ([kixel-ai/swole#233](https://github.com/kixel-ai/swole/pull/233)), which reuses `perf::Host::probe` without leasing a core, and respecting `bench.rs`'s probe/lease ordering (`Native::probe` at `bench.rs:147` supplies `perf.pmu` to `cores::reserve` at `bench.rs:314`, which intentionally leases its core only after builds finish; do not hold a core lease across builds or probe twice with diverging results). Prefer eliminating `trial()`'s false negatives directly if PMU contention/preemption is the culprit, or fixing core selection/governor handling if `governor` differs across cores.
- Update `crates/cargo-swole/tests/bench.rs:669-679` to include both runs' stderr (which prints `Native::host.describe()` and the leased core/governor line) in the `assert_eq!` failure message, and add a targeted regression test covering the confirmed root cause.

## Hosts

- linux - `perf_event_open` probing, hybrid PMUs, and cpufreq governors are Linux-only

## Closes

- [#235](https://github.com/kixel-ai/swole/issues/235)

## Related

- [Fix bench perf-sampling throttle failures and pairing spin flake](/quest/m0/bench-perf-throttle-and-pairing-flake.md) - touches the same test in `crates/cargo-swole/tests/bench.rs`
- [Host check command (swole doctor) and degraded-host hints](/quest/m1/agent-profiling/doctor.md) - reuses `perf::Host::probe` without leasing a core
