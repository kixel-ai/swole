# [S] Complete x86-64 oracle architectural state (K0, MXCSR, x87) and shared PMU hardening

## Goal

Close the remaining state-verification gaps in x86-64 SwoleSim's differential oracle (`K0`, `MXCSR`, and `x87` FPU state—required before `xsaveopt64`/`xsavec64` changes land), fix `clean_guest()` and `state::MAP32` pre-touching in x86-64 `pmu.rs`, harden `native_fault_child` and `test_support::isolated`, and deduplicate PMU validation logic between x86-64 and AArch64.

Non-goals: adding an unset `SWOLESIM_REQUIRE_PMU` environment variable (only gate CI where a PMU-capable runner actually runs it); modifying `x86_state.rs` (owned by [swolesim-x86-jit-and-sim-physics](/quest/m3/swolesim-x86-jit-and-sim-physics.md)).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after post-`#623` PR audit):

- ✅ Plan one `[S]` `x86_64` oracle/PMU hardening quest sequenced after [swolesim-loader-and-syscall-fuzzing](/quest/m3/swolesim-loader-and-syscall-fuzzing.md) (open PR `#635` touches `test_support.rs`) and gating [swolesim-x86-jit-and-sim-physics](/quest/m3/swolesim-x86-jit-and-sim-physics.md) so `K0`, `MXCSR`, and `x87` are verified by the differential oracle before `xsaveopt64`/`xsavec64` trampoline work starts, without adding an unused `SWOLESIM_REQUIRE_PMU` env var (rejected: touching `x86_state.rs` while `MXCSR`/x87 are unchecked; adding a dead env var that no CI host sets).

Implementation steps:

1. **Extend x86-64 `oracle::Snapshot` to full architectural state (`crates/swolesim/src/test/oracle.rs`):**
   - Widen `Masks` from `[u64; 7]` (`K1..K7`) to `[u64; 8]` (`K0..K7`) and cover `k0` writes in `vex_mask_encodings()` / EVEX tests.
   - Initialize `MXCSR` (`0x1f80`) in `native_enter`, save via `stmxcsr` in `snapshot_suffix`, and compare `mxcsr` in `Snapshot` (with a differential test verifying rounding-mode / exception-flag changes).
   - Initialize, save, and compare x87 FPU state (`FCW`, `FSW`, `FTW`, `ST0..ST7`) for allowed x87 instructions (`fld`, `fadd`, `fstp`, `fldcw`, `fnstcw`): capture x87 state in **host code** after the guest block returns (never via guest-side `fnstenv`/`fxsave` inside translated `snapshot_suffix`, and keep `validate_instruction`'s fail-closed refusals at `jit.rs:562-586` completely intact).
   - Delete the dead `K1` save/clobber/restore in `snapshot_suffix` (`oracle.rs:742-755`, where `store_zmm_rip` emits unmasked `k0` stores).

2. **Fix x86-64 PMU harness edge bugs and extract reusable PMU helpers (`crates/swolesim/src/test/oracle/pmu.rs`, `crates/swolesim/src/test_support.rs`):**
   - Run `clean_guest(bytes)` unconditionally in `perf_instruction_delta_with_protection` (not gated behind `counters.witness.is_some()` at `pmu.rs:325`) so an accidental `syscall` or far-branch test fails on AMD/non-Arrow-Lake hosts as well as Arrow Lake, and classify all far-branch/interrupt opcodes via `iced_x86` (`FlowControl::Interrupt`, `is_call_far`, `is_jmp_far`, `Mnemonic::Retf`, `Iret*`, `Int*`, `Syscall`, `Sysenter`).
   - Pre-touch `state::MAP32` alongside `SHARED` and `FAR_PAGE` in `pmu.rs:331-335` so `address_size_32_block` never takes a minor page fault inside the counted window.
   - Extract the arch-independent PMU `open_error`/`unavailable` errno table and `read_interval` validation logic from `test/oracle/pmu.rs` into `crates/swolesim/src/test_support.rs` (leaving `aarch64/linux/test/oracle/pmu.rs` untouched here so [aarch64-monitor-and-lse2-soundness](/quest/m3/aarch64-monitor-and-lse2-soundness.md) adopts the shared helpers and verifies them natively on `azure-arm`).

3. **Harden `native_fault_child` and `test_support::isolated` (`crates/swolesim/src/test/oracle.rs:582-621`, `crates/swolesim/src/test_support.rs:17-27`):**
   - In `native_fault_child`, avoid panicking `assert_eq!` unwinding into `libtest` inside the forked child (exit via `libc::_exit` on child setup failure), and reap `waitpid` when `reader.read_exact(&mut frame)` fails so child signal/exit status is reported rather than masked behind `UnexpectedEof`.
   - In `test_support::isolated`, ensure `#[ignore]` child invocations either pass `--ignored` or fail with a clear diagnostic instead of a confusing `"0 passed; 1 ignored"` mismatch.

4. **Verify:**
   - Run `nix develop --command quest gate just ci` on x86-64 Linux (confirming `_lint-arm` passes for the shared `test_support` PMU helpers) and confirm full `Snapshot` differential tests and PMU unit tests pass cleanly.

## Hosts

- linux
- x86_64

## Required

- [swolesim-loader-and-syscall-fuzzing](/quest/m3/swolesim-loader-and-syscall-fuzzing.md) - open PR `#635` touches `crates/swolesim/src/test_support.rs`
