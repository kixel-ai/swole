# [S] Fix AArch64 exclusive-monitor trace/fault bugs, LSE2 alignment, and sequence fuzzing

## Goal

Close three verified AArch64 exclusive-monitor soundness bugs introduced in [#628](https://github.com/kixel-ai/swole/pull/628), close the `FEAT_LSE2` `LDAR`/`STLR` alignment and RX-VMA asymmetries in `dispatch/arm.rs`, add a multi-instruction AArch64 sequence fuzzer closing the verification gap with x86-64 `fuzz.rs`, and harden the AArch64 PMU harness and `HWCAP` metadata from [#647](https://github.com/kixel-ai/swole/pull/647)/[#648](https://github.com/kixel-ai/swole/pull/648).

Non-goals: AArch64 block chaining or `mode == 0` execution (owned by [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md)); splitting `aarch64/mod.rs` (owned by [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md)).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after post-`#623` PR audit):

- ✅ Plan one `[S]` `aarch64` soundness quest sequenced after [swolesim-loader-and-syscall-fuzzing](/quest/m3/swolesim-loader-and-syscall-fuzzing.md) (open PR `#635` touches `dispatch/arm.rs`) and [x86-oracle-full-state-and-pmu-hardening](/quest/m3/x86-oracle-full-state-and-pmu-hardening.md) (provides shared `test_support` PMU helpers) and gating [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) (and transitively [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md)) so all three exclusive-monitor bugs are proved fixed before `aarch64/mod.rs` is split (rejected: deferring exclusive-monitor soundness behind the monolith split; bundling with x86-64 oracle hardening).

Implementation steps:

1. **Write failing regression tests first, then fix the three AArch64 exclusive-monitor bugs (`crates/swolesim/src/aarch64/mod.rs`, `aarch64/linux/jit.rs`, `dispatch/arm.rs`):**
   - **Non-`STXR`/non-`CLREX` terminal exit trace desync (`aarch64/mod.rs:624-632, 1472, 1592-1616, 1843-1848`):** `monitor_plan()` accepts arbitrary `terminal_exit` instructions (`RET`, `BR`, `BL`, `B`, `SVC`, `BRK`, `MRS`/`MSR`) as `monitor_end`, causing `blocks_and_events()` to emit `Stack`/`StackLink`/`Indirect` events that `translate()` never writes because post-window trace emission only fires for `Exclusive { load: false } | Clrex`. Fail closed in `monitor_plan()` on non-conditional, non-`STXR`/non-`CLREX` exits from an active exclusive monitor window (where a window cannot be traced cleanly, refuse it loudly).
   - **Synchronous `SIGSEGV` on `STXR` in a conditional CAS window (`aarch64/linux/jit.rs:47-66`, `dispatch/arm.rs:131-141`, `aarch64/mod.rs:1592-1646`):** Fix `fault_prefix()` (the live runtime bug) so a faulting `STXR` in `ldaxr; cmp; b.ne; stlxr` delivers the guest `SIGSEGV` cleanly instead of aborting with `"incomplete AArch64 fault trace"`, backed by a failing-first native differential fault test on a read-only page. As preparation for [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) Step 3, also record the currently unread `Point.trace_entries` *before* post-instruction deferred trace writes (`mod.rs:1600, 1612, 1615`)—or delete the unused field until fast-path recovery adopts it—so Step 3 cannot underflow `s.trace`.
   - **Untraced `LDR` inside `LDXR..CLREX` (`aarch64/mod.rs:491, 624-632, 1472, 1836-1842`):** Reject `instruction.memory != MemoryAccess::None` (other than the entry `Exclusive { load: true }`) in `monitor_plan()`, symmetric with `exclusive::store`, so a `LDR` inside `LDXR..CLREX` can never increment `BlockInfo.reads` while silently dropping `Kind::Read` cache/env trace events.

2. **Close `dispatch/arm.rs` and `decode.rs` soundness & host-parity gaps:**
   - **Unmapped-before-unaligned LSE fault ordering & `FEAT_LSE2` `OrderedLoadStore` (`dispatch/arm.rs:101-116`, `aarch64/linux/jit.rs:143-145`):** Check mapping presence before refusing unaligned LSE atomics so an unaligned access to an unmapped sentinel address (e.g. `0x1`) delivers guest `SIGSEGV`/`SIGBUS` instead of aborting with `"unaligned LSE atomic"`. Audit `OrderedLoadStore` (`LDAR`/`STLR`) for `FEAT_LSE2` (`HWCAP_USCAT`) host divergence (enforcing natural alignment fail-closed if block-splitting overhead is negligible on `moq`/`rind`, or documenting and testing the invariant clearly).
   - **Adjacent non-writable RX VMA stitching (`dispatch/arm.rs:35-48`):** Stitch only contiguous **non-writable** `PROT_READ | PROT_EXEC` VMAs (`!writable`) and stop at the first writable mapping—do **not** copy x86-64's loop verbatim, because AArch64 `translate` takes no first-writable-address stop parameter and `dispatch/arm.rs:38-40` forbids translating a store together with later writable code.
   - **Unary `alu_uses` mask (`aarch64/decode.rs:356`):** Fix `(word & 0x7fe0_fc00) == 0x5ac0_0000` (which only matched `RBIT`, missing `REV16`/`REV32`/`REV`/`CLZ`/`CLS` and spuriously marking `x0` as used).

3. **Add an AArch64 multi-instruction sequence fuzzer (`crates/swolesim/src/aarch64/linux/test/`):**
   - Fuzz multi-instruction sequences combining `LDXR`, `STXR`, `CLREX`, conditional/indirect branches, `LDR`/`STR`, `CAS`/`CASP`, and `x28`/`x30` through `translate_block` / `blocks_and_events`, mechanically asserting on every CFG path that emitted trace-word counts match `BlockInfo.events` and `Point.undo` (and `Point.trace_entries`, if retained) stay consistent with spills and deferred writes.

4. **Harden AArch64 PMU harness & `HWCAP` metadata (`aarch64/linux/test/oracle/pmu.rs`, `fingerprint.rs`, `doctor/test.rs`):**
   - Pin the test thread to the current CPU, replace in-bracket `libc::ioctl` + `assert_eq!` with an `#[inline(always)]` raw `svc #0` helper (matching x86-64 `test/oracle/pmu.rs:221-244`), reuse the shared PMU `unavailable`/`read_interval` helpers extracted into `test_support.rs` by [x86-oracle-full-state-and-pmu-hardening](/quest/m3/x86-oracle-full-state-and-pmu-hardening.md), and add a faulting `CAS`/`CASP` case to `pmu.rs:344`. (If this step plus `HWCAP2` naming pushes scope past `[S]`, spin Step 4 out cleanly rather than shrinking Steps 1–3.)
   - Export `SUPPORTED_HWCAP` (`aarch64/linux/mod.rs:14`) for downstream `cargo-swole` tests (`fingerprint.rs:902`, `doctor/test.rs`) that consume the simulator's mask—while **keeping** the independent `0x32_11fb` literal in `aarch64/linux/test.rs` so `a_guest_has_what_swolesim_supports_of_the_host_alone` never checks the constant against itself—and audit `azure-arm`'s `AT_HWCAP2` to name kernel-defined `HWCAP2` bits `24..` in `fingerprint.rs:536-594`.

5. **Verify:**
   - Run `nix develop --command quest gate just ci` natively on `azure-arm` (`aarch64-unknown-linux-gnu`) and x86-64 Linux, confirming bit-exact `azure-arm.txt` parity and zero regressions.

## Hosts

- linux
- aarch64

## Required

- [swolesim-loader-and-syscall-fuzzing](/quest/m3/swolesim-loader-and-syscall-fuzzing.md) - open PR `#635` touches `crates/swolesim/src/dispatch/arm.rs`
- [x86-oracle-full-state-and-pmu-hardening](/quest/m3/x86-oracle-full-state-and-pmu-hardening.md) - extracts shared PMU helpers into `crates/swolesim/src/test_support.rs` for `aarch64/linux/test/oracle/pmu.rs` to adopt
