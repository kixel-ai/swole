# [S] Make three tests that fail on nixos and fedora pass there

## Goal

`just ci` passes on the hosts that run swole's pre-push hook. At the head of main (`4c7dafc`) three tests fail on them, so a push there needs `--no-verify`.

## Plan

- Found while landing the profile-long-calls quest, which touches none of them: each fails the same on main.
- nixos (perf_event_paranoid 2, a busy host): `times_each_harness_benchmark` in `crates/cargo-swole/tests/bench.rs` expects an `estimated clock:u` in GHz and finds none. `crates/cargo-swole/src/diagnose.rs` derives it from cycles over user time, and user time's interval there spans zero (`lower` 0.0), so the ratio has no value.
- fedora (AMD IBS, paranoid -1): `counts_with_perf_counters_what_valgrind_does` finds `spawned[1000]` at 12558 natively against 13034 under Valgrind, and `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count` in `crates/cargo-swole/tests/run.rs` compares a report that differs.
- Reproduce each, fix the root cause (the test's premise or the code), never a looser bound or a skip.
