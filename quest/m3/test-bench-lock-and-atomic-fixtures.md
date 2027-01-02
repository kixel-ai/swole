# [S] Align bench_lock CPU selection with cores.rs and make shared fixture writes atomic

## Goal

Fix two test-harness concurrency bugs introduced in [#632](https://github.com/kixel-ai/swole/pull/632) and [#634](https://github.com/kixel-ai/swole/pull/634): `bench_lock.rs` panicking or colliding on `isolcpus` and big.LITTLE AArch64 hosts (plus SMT sibling contention and head-of-line waiter blocking), and non-atomic in-place file truncation in `fixture-member.sh` and `common::script` under concurrent test execution.

Non-goals: routing `run.rs`'s five non-timing `bench` tests off `LOCK_EX` (owned by [ci-lock-etxtbsy-and-scratch-test-fixes](/quest/m3/ci-lock-etxtbsy-and-scratch-test-fixes.md)); modifying production `swole bench` core selection in `cores.rs`.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after post-`#623` PR audit):

- ✅ Split test-harness concurrency fixes from CI workflow/scoping changes into two focused `[S]` quests, listing both `x86_64` and `aarch64` here so `cpu_capacity` and `isolcpus` parity are validated on real hosts (rejected: bundling `bench_lock.rs` with `native-scope.sh`/macOS/Windows CI plumbing into an overloaded `[S]` quest; validating `cpu_capacity` on `x86_64` alone).

Implementation steps:

1. **Align `bench_lock.rs` with `cores.rs` (`crates/cargo-swole/tests/integration/common/bench_lock.rs:88-155`):**
   - Mirror `cores::performance()` and `cores::preferred_cpu()` (`crates/cargo-swole/src/cores.rs:34-40, 124-137`) in `bench_lock::candidates`:
     - Account for `/sys/devices/system/cpu/isolated` (`isolcpus`) so a helper CPU can never outrank `self.cpu` in `preferred_cpu` (or fall back cleanly to host `LOCK_EX` when `isolated` prevents safe per-CPU slot partitioning).
     - On AArch64, account for `/sys/devices/system/cpu/cpu*/cpu_capacity` (`highest_capacity`) alongside Intel's `/sys/bus/event_source/devices/cpu_core/cpus`, preventing `Reservation::output` panics and CPU collisions on heterogeneous ARM hosts.
   - Partition `helpers` and `timing` by physical core (`/sys/devices/system/cpu/cpuN/topology/core_cpus_list` or `thread_siblings_list`, falling back to `split_off`) so timing CPUs do not share physical cores and L1 caches with SMT siblings running parallel `rustc` helper builds—**preserving the invariant that every reserved `timing` CPU strictly outranks every `helper` CPU in the child's affinity mask** (e.g., on SMT hosts numbering siblings `N` and `N + half`, exclude helper cores' upper siblings from the mask so `cores::preferred_cpu` always picks the reserved `timing` CPU rather than a helper sibling).
   - Avoid head-of-line blocking in `reserve()` (`bench_lock.rs:146-152`) by trying all `timing` slots rather than committing a waiter to one fixed slot that may be held across a long paired test.
   - Add unit tests covering `isolcpus`, heterogeneous AArch64 `cpu_capacity`, and SMT sibling partitioning.

2. **Make shared fixture owner and wrapper script writes atomic (`crates/cargo-swole/tests/integration/common/fixture-member.sh:17-25`, `common/mod.rs:230-239`):**
   - In `fixture-member.sh`, write `"$FIXTURE_RUN $FIXTURE_TEST"` to a PID-suffixed temp file and `mv -f` atomically onto `"$owner"` (guarding concurrent reads cleanly under `set -efu`) so two parallel `rustc` processes never observe a truncated empty `$owner` file and abort silently.
   - In `common::script`, write the script body to a unique sibling temp file (`"$1.$$"`), `chmod 755`, and `mv -f` atomically onto `"$1"` so parallel `cargo test` processes sharing `target/fixture-target` cannot cause `ETXTBSY` or execute a half-written `fixture-target/bin/{cargo,member}` script.

3. **Verify:**
   - Run `nix develop --command quest gate just ci` on x86-64 Linux and `azure-arm` (`aarch64-unknown-linux-gnu`), confirming parallel `bench` and `test` integration suites pass reliably.

## Hosts

- linux
- x86_64
- aarch64

## Related

- [ci-lock-etxtbsy-and-scratch-test-fixes](/quest/m3/ci-lock-etxtbsy-and-scratch-test-fixes.md) - routes `run.rs` non-timing `bench` tests off `LOCK_EX`
