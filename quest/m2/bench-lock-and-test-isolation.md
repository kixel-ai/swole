# [S] Unblock swole-bench lock serialization across tests and multi-agent hosts

## Goal

Stop `swole`'s own integration tests from serializing single-file on the host-wide `/dev/shm/swole-bench.lock` (currently accounting for the entire 78.90s integration tail—67% of Linux `Queue / Check`—and colliding with concurrent agents/CI slots on shared hosts), without silently weakening real `swole bench` timing isolation or adding user-facing config knobs.

Non-goals: weakening paired confidence-interval guarantees (`ALPHA`); changing `swole bench`'s CLI or report schema; or duplicating the per-sample `cp --` / merged counter pass work in [Spike bench launch-copy elimination and merged counter pass](/quest/m2/spike-bench-launch-and-counter-pass.md).

## Plan

Verified bottleneck (`Queue` run `52420813044`, `crates/cargo-swole/src/cores.rs:14`):

- Every `swole bench` and `swole inspect --native` takes an exclusive host-wide `flock` on `/dev/shm/swole-bench.lock`.
- In Linux `just ci` (`118.5s` total), `tests/integration/main.rs` took `78.90s`. All 6 tests that ran >60s (`bench::pairs_a_base_commit_with_the_working_tree` `78.9s`, `run::self_timed_checks_every_call_and_compares_exactly` `77.1s`, `bench::times_a_selection_only_one_side_has` `75.0s`, `inspect::linked_worktrees_share_one_compare_checkout_and_target` `71.0s`, `bench::reports_windows_and_unresolved_verdicts_end_to_end` `63.7s`, `run::filters_cargo_targets_per_checkout` `60.5s`) plus the 3 earlier `bench::*` tests (`33s`–`54s`) invoke `swole bench` and queued single-file behind `/dev/shm/swole-bench.lock`.
- On shared Linux hosts and multi-slot CI runners sharing `/dev/shm`, running `just ci` on `swole` also blocks any concurrent agent running `swole bench` on `moq` or `rind` (and vice versa).
- **Critical constraint (`crates/cargo-swole/src/cores.rs:72`):** `cores::reserve` always pins single-threaded runs to `cpus.last()`, and `/dev/shm/swole-bench.lock` is the only mechanism keeping two runs off that CPU. Simply hiding the lock (via private `/dev/shm` or a test env var) would let integration tests run on the same last CPU as a concurrent real `swole bench` on `moq`/`rind` (silently skewing its intervals with no lock-wait message) and time-share that single CPU with each other (putting wall-clock assertions such as `work` and `long_call` being `slower` at risk).

Decided 2026-12-29 (afk, `/quest-afk`):

- ✅ Isolate only non-wall-clock/self-timed integration tests in a private `/dev/shm` mount namespace that holds the real host `/dev/shm/swole-bench.lock` shared (`LOCK_SH`) while keeping real wall-clock tests and production `swole bench` on exclusive (`LOCK_EX`) host-wide `/dev/shm/swole-bench.lock` — removes most of the 79s test-lock queue with zero production bypass knobs while yielding to any real single-threaded or threaded host `swole bench` run (avoiding shared-CPU and LLC/turbo interference with real runs) (rejected: internal test-only env var in `cores.rs`; production per-core lock leases `/dev/shm/swole-bench-cpu-<n>.lock`; keeping exclusive host-wide serialization across all integration tests).

Implementation plan:

- Keep production `/dev/shm/swole-bench.lock` strictly host-wide (`LOCK_EX`) and zero-config (no production bypass env var).
- Split tests into two tiers:
  1. **Isolated non-wall-clock / synthetic-timer tests** (`self_timed_checks_every_call_and_compares_exactly`, `distinguishes_process_layout_from_a_repeatable_change`, `heavy_setup_pairs_reach_a_second_checkpoint`, `filters_cargo_targets_per_checkout`, `linked_worktrees_share_one_compare_checkout_and_target`, `times_a_selection_only_one_side_has`):
     - Acquire a shared `flock` (`LOCK_SH`) on the real host `/dev/shm/swole-bench.lock` before launching the child and keep that descriptor held for the child's lifetime. Multiple isolated tests hold `LOCK_SH` concurrently with one another, while any real single-threaded or threaded `swole bench` (or Tier 2 test) taking `LOCK_EX` on the host lock cleanly excludes them (and vice versa), avoiding CPU, LLC, and turbo interference with real benchmark runs.
     - Launch each `swole` child through a single-threaded helper step (`unshare(CLONE_NEWUSER | CLONE_NEWNS)` after `fork()` / in a single-threaded helper, since Linux refuses `unshare(CLONE_NEWUSER)` in multithreaded `cargo test` processes) that only privatizes mounts and mounts a private `tmpfs` on `/dev/shm` (do not reuse `crates/cargo-swole/src/test/sandbox.rs`'s read-only bind mounts). Inside that private `/dev/shm`, the child's own `LOCK_EX` on `/dev/shm/swole-bench.lock` does not block sibling isolated tests.
     - Give each isolated child a multi-CPU affinity mask excluding the host's `cpus.last()` whose highest allowed CPU is distinct across concurrent isolated tests when enough CPUs exist (wrapping across the non-last CPUs when tests outnumber available CPUs, rather than pinning to a single CPU and serializing nested Cargo builds).
     - Fall back to the real host lock (with a printed diagnostic so silent fallback cannot mask a missing speedup) on 1-CPU hosts or where unprivileged user namespaces are unavailable.
  2. **Host-lock tests (default):** Real wall-clock discrimination tests (`times_each_harness_benchmark`, `pairs_a_base_commit_with_the_working_tree`, `reports_windows_and_unresolved_verdicts_end_to_end`) and **any unlisted test** (including `late_worker`, `lifecycle_interrupts_live_benchmarks_and_removes_launches`, and `inspect --native` tests) keep using the real host `/dev/shm/swole-bench.lock` (`LOCK_EX`) directly.

## Hosts

- linux - `/dev/shm/swole-bench.lock` and CPU reservation are Linux-only

## Related

- [Deduplicate integration test target dirs and cap inner test parallelism](/quest/m2/test-suite-target-reuse-and-pacing.md) - removes the remaining build-time cost of these tests
- [Spike bench launch-copy elimination and merged counter pass](/quest/m2/spike-bench-launch-and-counter-pass.md) - reduces per-benchmark `swole bench` duration
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked
