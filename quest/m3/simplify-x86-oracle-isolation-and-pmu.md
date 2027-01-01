# [S] Replace x86-64 oracle RPC daemon with isolated() and slim PMU harness

## Goal

Replace the 526-line custom binary RPC daemon in `crates/swolesim/src/test/oracle/worker.rs` ([#609](https://github.com/kixel-ai/swole/pull/609)) with AArch64's ~24-line `isolated(|| ...)` self-exec pattern (`--exact <test>`), closing the parent-process `native_snapshot` / `arch_prctl(ARCH_SET_FS)` leaks and ~138 per-run self-execs, and slim/generalize the 564-line stepping-`0xc0662`-only PMU harness in `crates/swolesim/src/test/oracle/pmu.rs` ([#613](https://github.com/kixel-ai/swole/pull/613)).

Non-goals: weakening fail-closed post-open PMU diagnostics (multiplexing, backwards counts, EOF, witness failure); weakening differential architectural-state coverage; changing production `swolesim` runtime code.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Replace `worker.rs` with AArch64's `isolated()` pattern and slim/generalize `pmu.rs` in `m3`, deleting ~800+ LOC of custom RPC/harness-testing-harness scaffolding while actually isolating `native_snapshot` and `ARCH_SET_FS` (rejected: keeping `worker.rs` and `pmu.rs` with point fixes; leaving `#609` and `#613` untouched).

Implementation steps:

1. **Unify exec isolation with AArch64's `isolated()` helper:**
   - Extract a small shared `isolated(test: impl FnOnce())` helper (mirroring `crates/swolesim/src/aarch64/linux/test.rs:47-70`) that re-execs the test binary with `--exact <test_name> --nocapture` and an env sentinel, letting each x86-64 oracle/fuzz `#[test]` run both `native_snapshot` (including `arch_prctl(ARCH_SET_FS)` and fixed `GUEST`/`SHARED`/`FAR_PAGE` maps) and translated execution inside one isolated child process.
   - Delete `crates/swolesim/src/test/oracle/worker.rs`, its phantom `#[test] fn entry()` hardcoded path, `InstructionReply = [u64; 11]` wire encoding, `NATIVE_MAPPING_LOCK`, `SYS_close_range`/`SYS_pidfd_open` daemon plumbing, and `SWOLESIM_ORACLE_PROBE` modes.
   - Reuse one `mem::code()` and `state::install()` across batched cases within each isolated test process instead of mapping/unmapping 256 MiB + 16 MiB per individual case.

2. **Slim and generalize `crates/swolesim/src/test/oracle/pmu.rs`:**
   - Replace the hardcoded single-stepping `const ARROW_LAKE: u32 = 0xc0662` witness table (`pmu.rs:77-84`) with a cleaner lookup: resolve `BR_INST_RETIRED.FAR_BRANCH` (or equivalent documented event) from sysfs `/sys/bus/event_source/devices/*/events/` or CPU family/model where verified, and guard `CLEAN_FAR_BRANCHES == 1` with a precondition check that the guest block contains no `syscall` / far-branch instruction.
   - Remove the RPC-layer coupling and prune the ~190 lines of meta-tests testing `pmu.rs`'s internal helpers, keeping concise tests for contamination classification and fail-closed post-open error handling (multiplexing, EOF, backwards counts, exhausted retries).

3. **Verify:**
   - Run `nix develop --command quest gate just ci` on x86-64 Linux (both bare-metal PMU-enabled hosts such as `fedora` and `desktop` to confirm zero Arrow Lake +1 `instructions:u` flakes, and non-PMU VMs to confirm clean behavior).
   - Confirm `cargo test -p swolesim` wall time and process spawn count drop sharply compared to `main`.

## Hosts

- linux
- x86_64

## Required

- [x86-jit-and-fuzz-soundness](/quest/m2/x86-jit-and-fuzz-soundness.md) - fixes x86-64 JIT, fuzz, and `oracle.rs` architectural-state checks first
