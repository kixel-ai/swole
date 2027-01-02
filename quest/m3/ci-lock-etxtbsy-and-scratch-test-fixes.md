# [XS] Fix bench-lock contention in run.rs, justfile parallel ETXTBSY, and /scratch test path

## Goal

Close three small, verified CI and local test-runner friction bugs cleanly:

1. **Move `run.rs` / `run/throughput.rs` non-timing `bench` tests off host-wide `LOCK_EX` (`#636`):** route the five listed tests through `common::non_timing()` (or shared `common::Bench` where fingerprints are compared) so they stop queuing for 45–58 s each behind `/dev/shm/swole-bench.lock`.
2. **Eliminate `[parallel]` shebang `ETXTBSY` races in `justfile` (`#640`):** convert parallel shebang recipes (`_lint-preloads` and any sibling shebang recipes under `[parallel]`) to linewise commands (no temp script written by `just` while parallel siblings `fork`/`exec`).
3. **Make `verifies_both_the_file_and_the_path_setup_used` layout-independent (`#641`):** allocate a unique temporary root outside the test executable's canonical parent instead of hardcoding `/scratch`, and verify both real-directory and symlinked `target` layouts.

Non-goals: weakening timing assertions in actual wall-clock `bench` tests; changing production `swole` behavior.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Bundle the three small, verified CI/test friction fixes (`#636`, `#640`, `#641`) into one fast `[XS]` quest (rejected: leaving 50s+ exclusive lock stalls and `ETXTBSY` CI failures open).

Implementation steps:

1. **Route non-timing `bench` tests in `run.rs` and `run/throughput.rs` off `LOCK_EX` (`#636`):**
   - Update `bench_refuses_a_static_executable_in_the_heap_pass`, `detects_c11_threads_and_uncounted_or_late_workers`, `builds_one_binary_for_every_mode_whatever_the_checkout_path`, `rejects_recorded_counter_overflow`, and `throughput::throughput_is_local_to_the_selected_case` to use `common::non_timing()` (or `common::Bench` where needed for fingerprint parity), keeping all assertions unchanged.

2. **Remove shebang temp-file race from `[parallel]` recipes (`#640`):**
   - Audit every recipe invoked under `[parallel]` in `justfile` (`_lint-parallel`, etc.) and replace shebang (`#!/usr/bin/env bash`) bodies with linewise recipes so `just` never creates executable temp files concurrently with sibling `fork()`s.

3. **Fix `/scratch` checkout assumption in `inputs/test.rs` (`#641`):**
   - Replace the hardcoded `/scratch` temporary root in `inputs::test::verifies_both_the_file_and_the_path_setup_used` with a temporary directory guaranteed not to contain the test executable (e.g., a dedicated subdirectory inside the test's own temp dir), covering canonical path ownership cleanly.

4. **Verify:**
   - Run `nix develop --command quest gate just ci`, confirm the five updated `run.rs` tests finish in seconds rather than queuing on `LOCK_EX`, and verify `verifies_both_the_file_and_the_path_setup_used` passes cleanly.

## Hosts

- linux
- x86_64

## Closes

- [#636](https://github.com/kixel-ai/swole/issues/636) - route `run.rs` non-timing `swole bench` tests off the exclusive host lock
- [#640](https://github.com/kixel-ai/swole/issues/640) - eliminate `[parallel]` shebang `ETXTBSY` races in `justfile`
- [#641](https://github.com/kixel-ai/swole/issues/641) - make `inputs::test::verifies_both_the_file_and_the_path_setup_used` independent of `/scratch` checkouts
