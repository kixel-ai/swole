# [S] Slim diagnostics and doctor to surviving measures

## Goal

Trim `crates/cargo-swole/src/diagnose.rs` (~1,758 LOC) to concise `likely cause` rules over the surviving `sim` and `bench` measures (`more instructions`, cache/branch misses, allocations) alongside `hot` functions and `alloc_sites`, removing dead `findings` heuristics and obsolete `doctor.rs` checks left behind by the pruned features.

Non-goals: adding new HTML scorecards (`unified-report`), expanding `findings` heuristics, or changing `sim`'s `hot` functions or `alloc_sites` tables.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Drop unbuilt `unified-report.md`, `findings-culprits.md`, `findings-signal.md`, and `bench-icache-placement/*`, and slim `diagnose.rs` to concise `likely cause` + `hot` functions + `alloc_sites` (rejected: keeping `swole report` (`unified-report.md`); keeping `findings-*` quests; keeping all unbuilt quests).

Implementation guidance:

- Remove dead single-run `findings` rules and `likely cause` branches in `crates/cargo-swole/src/diagnose.rs` that depended on deleted features (`offcpu`, `top-down`, `scaling`, `alloc_profile` histograms/realloc moves, `quick`, Windows ETW edge gating, `cycles/ref-cycles`, `dTLB`/`iTLB` MPKI), leaving crisp, readable diagnosis over surviving measures.
- Audit `crates/cargo-swole/src/doctor.rs` and prune checks, text, and JSON fields for deleted features while keeping surviving checks (`bench_counters`, `perf_kernel`, `sampling` for `inspect --native`, `valgrind`/`valgrind_cpu_features`, `stack_limit`, `tmp_exec`, `objdump`, and the temporary `test_sandbox`/`test_io_uring` checks until `retire-swole-test` removes them).
- Update `docs/reference.md`, `docs/agent-workflow.md`, and unit/integration tests, and verify `just ci` passes.

## Required

- [Remove Windows ETW broker and DLL injection, keeping wall-clock bench](/quest/m0/prune/windows-etw-and-injection.md) - removes Windows ETW edge gating and diagnostics
- [Delete scaling curve fitting, swole bisect, and alloc_profile histograms](/quest/m0/prune/drop-scaling-bisect-alloc-profile.md) - removes `scaling` and `alloc_profile` findings
- [Delete off-CPU tracefs tracing and bench cycles:pp function sampling](/quest/m0/prune/drop-privileged-bench-profiling.md) - removes `offcpu` and `bench` sampling checks and diagnostics
- [Simplify bench perf counters to plain read() over basic hardware events](/quest/m0/prune/simplify-perf-counters.md) - removes top-down and vendor-counter diagnostics
