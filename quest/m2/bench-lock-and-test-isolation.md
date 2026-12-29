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

Once the maintainer chooses the lock isolation strategy below:

- **If private `/dev/shm` namespace + non-last CPU affinity for non-timing tests (Recommended):** Keep production `/dev/shm/swole-bench.lock` strictly host-wide and zero-config (no production bypass env var). Split tests into two tiers:
  1. Non-wall-clock / synthetic-timer tests (`self_timed_checks_every_call_and_compares_exactly`, `heavy_setup_pairs_reach_a_second_checkpoint`, `filters_cargo_targets_per_checkout`, `linked_worktrees_share_one_compare_checkout_and_target`, `times_a_selection_only_one_side_has`, `reports_windows_and_unresolved_verdicts_end_to_end`) run inside an unprivileged Linux user+mount namespace with a private `/dev/shm` tmpfs (reusing `crates/cargo-swole/src/test/sandbox.rs`'s namespace pattern) **and** a CPU affinity mask excluding `cpus.last()` (pinning each isolated test to a distinct non-last CPU when the host has multiple CPUs, falling back to the host lock on 1-CPU hosts or where user namespaces are unavailable). That keeps isolated tests completely off the CPU a real host `swole bench` pins to and prevents them from time-sharing one core with each other.
  2. Real wall-clock discrimination tests (`times_each_harness_benchmark`, `pairs_a_base_commit_with_the_working_tree`, `distinguishes_process_layout_from_a_repeatable_change`) and `cores::test` keep using the real host `/dev/shm/swole-bench.lock`, preserving full isolation against real host `swole bench` runs.
- **If internal test-only lock path env var:** Support an undocumented test-only lock-path override in `cores.rs` for non-wall-clock tests, paired with the same non-last CPU affinity exclusion so isolated tests cannot land on `cpus.last()` beside a real host run.
- **If production per-core lock leases:** Replace `/dev/shm/swole-bench.lock` with per-core leases (`/dev/shm/swole-bench-cpu-<n>.lock`) for single-threaded benchmarks (picking the first free core from the back rather than always `cpus.last()`) and a whole-host lock only for threaded benchmarks, measuring LLC/turbo interference on `moq`/`rind` A/A pairs first.

## Waiting

- Maintainer: How should `/dev/shm/swole-bench.lock` serialization be resolved for `swole`'s integration tests (currently 67% of Linux `just ci`) and shared multi-agent hosts, given that `cores::reserve` always pins single-threaded runs to `cpus.last()`?
  - Isolate only non-wall-clock/self-timed integration tests in a private `/dev/shm` mount namespace pinned off `cpus.last()`, keeping real wall-clock tests and production `swole bench` on host-wide `/dev/shm/swole-bench.lock` (Recommended) - removes most of the 79s test-lock queue with zero production bypass knobs and keeps tests off `cpus.last()`; residual trade-off is that isolated tests still share host LLC/turbo while a real `swole bench` runs elsewhere on the machine (unless they also check/yield to the host lock)
  - Add an internal test-only env var in `cores.rs` to redirect the lock path for non-wall-clock tests pinned off `cpus.last()` - simpler and works where unprivileged user namespaces are disabled, but adds an env-var bypass to production `cores.rs` and carries the same shared-LLC/turbo caveat beside real host runs
  - Move production `swole bench` to per-core lock leases (`/dev/shm/swole-bench-cpu-<n>.lock`, assigning a distinct free CPU per run) for single-threaded benchmarks - unlocks concurrent `swole bench` across both tests and agents on multi-core hosts without colliding on `cpus.last()`, at the cost of shared LLC/memory-bandwidth/turbo interference between concurrent runs (requires A/A noise verification)
  - Keep the single host-wide lock everywhere - preserves exact current LLC/turbo isolation, accepting serialized `bench` integration tests (~79s tail) and cross-agent lock waits

## Hosts

- linux - `/dev/shm/swole-bench.lock` and CPU reservation are Linux-only

## Related

- [Deduplicate integration test target dirs and cap inner test parallelism](/quest/m2/test-suite-target-reuse-and-pacing.md) - removes the remaining build-time cost of these tests
- [Spike bench launch-copy elimination and merged counter pass](/quest/m2/spike-bench-launch-and-counter-pass.md) - reduces per-benchmark `swole bench` duration
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked
