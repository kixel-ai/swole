# [S] Parallelize bench integration tests on non_timing() and trim redundant Windows/bench runs

## Goal

Eliminate host-wide `LOCK_EX` bench-lock serialization and redundant benchmark-measurement CPU burn in `crates/cargo-swole/tests/integration/bench.rs` and `windows.rs` — saving ~4–6 local CPU-hours/week, cutting `Queue / Check` run time by ~45–50% (slashing the 3.6h/week serial merge-queue wait), cutting `Check / windows` integration tests from ~65s to ~15s, and shrinking `Check / macos` `bench::*` wall time (~94s) and cross-agent contention on shared Linux hosts.

Non-goals: weakening statistical thresholds, removing end-to-end paired/window/verdict/PMU assertions, or changing production `swole bench` sampling budgets (`CAP`, `SETUP_CAP`, `FLOOR`) or locking (`cores.rs`).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after dev-cycle CPU & CI telemetry audit):

- ✅ Move `bench.rs`'s integration tests onto a multi-CPU-safe `common::non_timing()` (per-test P-core pinning + `LOCK_SH` + private `/dev/shm`), deduplicate the redundant paired `--json` pass in `pairs_a_base_commit_with_the_working_tree`, and filter `windows.rs` to `::alone` in one `m2` `[S]` quest (rejected: moving `bench::*` integration tests out of `just ci` to nightly; changing production `swole bench` sampling budgets).

Implementation steps:

1. **Make `common::non_timing()` multi-CPU-safe and route `bench.rs` integration tests through it (`crates/cargo-swole/tests/integration/common/bench_lock.rs`, `bench.rs`):**
   - Currently `times_each_harness_benchmark` (`bench.rs:106`, +12.3s), `pairs_a_base_commit_with_the_working_tree` (`bench.rs:711`, +10.9s), and `reports_windows_and_unresolved_verdicts_end_to_end` (`bench.rs:1172`, +16.8s) call `.output()` directly instead of `common::non_timing(command)`. They acquire `LOCK_EX` on host-wide `/dev/shm/swole-bench.lock`, serializing against each other, blocking the 4 `LOCK_SH` `non_timing()` tests behind them (57.6s out of 97.7s of `Queue / Check`'s integration run), and blocking concurrent agents' `just ci` runs on shared dev hosts.
   - Update `crates/cargo-swole/tests/integration/common/bench_lock.rs` so each child's affinity mask always contains **at least two CPUs** (when ≥3 eligible CPUs exist, skip giving any child a 1-CPU mask like CPU 0 alone, since `crates/swole/benches/fixture.rs`'s `handed` setup panics if `allowed().len() < 2` — e.g., on 4-vCPU hosts like `ubuntu-24.04-arm` when 3 tests take CPUs 2, 1, 0; fall back to host lock if fewer than 3 eligible CPUs are available so the timing CPU stays distinct from a helper CPU and the host's last CPU remains reserved). Update `non_timing()`'s doc comment (`common/mod.rs:226-227`) to accurately state it covers tests with coarse wall-clock / `CPUs busy` / clock-tick / PMU checks as long as each child gets its own dedicated timing CPU.
   - Route `times_each_harness_benchmark`, `pairs_a_base_commit_with_the_working_tree`, and `reports_windows_and_unresolved_verdicts_end_to_end` through `common::non_timing()`. Note these tests verify not only 8× spin ratios (`unstable[8000]` vs `unstable[1000]`, `work`, `long_call`) but also clock-tick, `CPUs busy` (`slept` vs `unstable[8000]`), `fields[64]` drop exclusion, and PMU instruction/IPC checks — if any assertion shows sensitivity under parallel `non_timing()` load, diagnose and fix the root cause (or keep only the genuinely host-sensitive pass exclusive) rather than loosening assertions.

2. **Deduplicate the redundant paired `--json` pass inside `pairs_a_base_commit_with_the_working_tree` (`bench.rs:915-960`):**
   - This test currently executes `swole bench` 6 times, including two consecutive paired `--json` passes right next to each other (one with `--report report.json` at line 928 and one with `--out metrics-json.json` and no `--report` at line 935), while keeping both paired table runs untouched (`--json` replaces the table on stdout, so the table runs cannot be merged into `--json`).
   - Combine the assertions of the two paired `--json` runs where safe (keeping at least one `--json` pass with no `--report` and one check of `--json` stdout parity with `--report`, or verifying `executable_blake3` on the first `--json` pass while verifying `--json --out` without `--report`), trimming redundant bench runs without dropping any schema, table, `base_fingerprint`, `environment changed`, or `metrics.json` assertion.

3. **Filter `crates/cargo-swole/tests/integration/windows.rs` to the benchmark it actually asserts:**
   - `times_the_harness_fixture_alone` (`windows.rs:15`, 9.3s) times all 23 benchmarks in `crates/swole/benches/fixture.rs` (including `slept`, `spawned[100000]`, and million-spin `prepared`/`fields` setups) and then only asserts on `crates/swole/benches/fixture.rs::alone`. Pass `--filter ::alone`.
   - `times_a_paired_harness_fixture` (`windows.rs:51`, 34.5s — over half of Windows's 64.8s integration suite) times all 23 benchmarks twice (`base` + `head`) in the default `target/` dir and only asserts `report["mode"] == "bench"` and `report["base"].len() == 40`. Pass `--filter ::alone` and `.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"))` (reusing `times_the_harness_fixture_alone`'s compiled fixture binary).

4. **Verify:**
   - Run `nix develop --command quest gate just ci` on x86-64 Linux (both a full host such as `azure-x64`/`fedora` **and** a 4-vCPU constrained test such as `taskset -c 0-3` to prove `handed` never sees a 1-CPU mask) and record before/after `tests/integration/main.rs` wall time, `bench::*` tail duration, and CPU-seconds in PR `## Validation`. Confirm Windows/macOS cross-clippy passes (`just _lint-windows`) and monitor post-merge `Check / windows` and `Check / macos` durations.

## Hosts

- linux
- x86_64

## Related

- [share-test-fixture-targets-and-clippy-cache](/quest/m2/share-test-fixture-targets-and-clippy-cache.md) - moves `pairs_a_base_commit_with_the_working_tree` onto shared `fixture-target`
- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - closes the separate 440s AArch64 SwoleSim runtime gap on `Check / aarch64-linux`
