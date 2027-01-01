# [S] Investigate and fix intermittent x86-64 oracle PMU +1 mismatch

## Goal

Investigate and eliminate the intermittent +1 hardware `instructions:u` mismatch in `swolesim`'s x86-64 differential oracle under parallel `just ci` on hybrid Intel CPUs by capturing pinned CPU/PMU identity and raw measured/overhead/timing counts on failure, tightening the native PMU measurement harness, and proving exact parity on bare-metal hybrid hardware without relaxing exact equality or multiplexing refusal.

Non-goals: relaxing exact `instructions == expected_ir` equality (`±1` tolerance) or fail-closed multiplexing refusal, blindly pinning the oracle to `cpu_core` without bare-metal root-cause proof, folding this work into [swolesim-oracle-exec-isolation](/quest/m2/swolesim-oracle-exec-isolation.md), or gating `m2`'s initial `swolesim` release ([publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md) / [announce-swole](/quest/m2/announce-swole.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` for https://github.com/kixel-ai/swole/issues/608):

- ✅ Add CPU/PMU/raw-count failure diagnostics and fail-closed counter checks, investigate and reproduce the +1 mismatch on bare-metal hybrid Intel hardware (covering both `cpu_core` and `cpu_atom`), tighten the x86-64 PMU harness in `crates/swolesim/src/test/oracle.rs` (localized to `oracle.rs:326-525` and `2605-2620`), and apply the minimal sound root-cause fix while preserving exact equality and fail-closed multiplexing refusal. Place in `m2` as non-release-gating and separate from [swolesim-oracle-exec-isolation](/quest/m2/swolesim-oracle-exec-isolation.md) so fork-deadlock fixes do not block on bare-metal hybrid Intel PMU repro (rejected: a direct `XS` logging-only fix, which cannot investigate or eliminate the bare-metal hybrid Intel flake—especially from `azure-x64`, which has no hardware PMU in `/sys/bus/event_source/devices/`; folding into `/quest/m2/swolesim-oracle-exec-isolation.md`, which has an orthogonal failure mode and different verification hardware; relaxing exact equality (`±1` tolerance) or blindly pinning to `cpu_core`, which violates `#608` and `AGENTS.md`'s never-emit-an-untrusted-number rule; gating `publish-swolesim-initial` / `announce-swole`, since this is a test-oracle reliability investigation rather than a published-crate soundness or API blocker).

Culprit context: originated in PR [#556](https://github.com/kixel-ai/swole/pull/556) (`8a0992b9`), which authored the x86-64 oracle PMU harness and `control_flow_block(3)`.

Verified baseline (`67c4427d`):

- The simulated count (`37`) and `control_flow_block(3)` (`crates/swolesim/src/test/oracle.rs:1037-1050, 1507-1521, 2080-2121`) are exact (`31` prefix + `6` body = `37`); `assert_eq!(translated_ir, 37)` (`oracle.rs:2428`) passed immediately before `assert_hardware_ir` failed at `oracle.rs:2607` (`38` vs `37`).
- `CpuAffinity::pin_current()` (`oracle.rs:326-368`) already pins to one CPU across both `block` and `empty`, ruling out cross-CPU migration between the two reads.
- Leading hypotheses requiring bare-metal hybrid Intel repro: (a) asynchronous hardware interrupt / TLB-shootdown IPI / minor fault +1 overcount on Intel `INST_RETIRED.ANY` under saturated parallel `just ci`, or (b) hybrid `cpu_atom` (Skymont) vs `cpu_core` (Lion Cove) PMU interaction on `push rax; ret 8; lea rsp, [rsp-8]`.

Implementation steps (keep edits localized to `crates/swolesim/src/test/oracle.rs:326-525` and `2605-2620` to minimize overlap with `swolesim-oracle-exec-isolation`; both touch `PERF_FLAG_FD_CLOEXEC` at `oracle.rs:412` and the lock around `perf_instruction_delta_with_protection` at `oracle.rs:468-469`, so whichever lands second merges `main`):

1. **Diagnostics & fail-closed counter checks:**
   - Retain the pinned CPU ID in `CpuAffinity::pin_current()` (`oracle.rs:326-368`), resolve the PMU name from `/sys/bus/event_source/devices/*/cpus` with a `"cpu"` fallback on non-hybrid hosts where no device exposes a `cpus` file (matching `Pmu::find_in` in `crates/cargo-swole/src/perf.rs:481-486`), and never let this best-effort diagnostic lookup fail the measurement.
   - Preserve per-read `(count, time_enabled, time_running)` from `read_instruction_counter` (`oracle.rs:421-436`) for both `block` (`measured`) and `empty` (`overhead`).
   - Return structured measurement metadata from `perf_instruction_delta_with_protection` (`oracle.rs:468-525`) so `assert_hardware_ir` / `assert_hardware_ir_with_protection` (`oracle.rs:2605-2620`) print pinned CPU, PMU name, raw `measured`, raw `overhead`, and per-read `(time_enabled, time_running)` for both reads on mismatch.
   - Fail closed on `time_enabled == 0` (in addition to `time_running != time_enabled` at `oracle.rs:432`), report `read == 0` (EOF) distinctly as a pinned counter that could not be scheduled rather than a generic short read (see `crates/cargo-swole/src/perf.rs:1085`), and distinguish `perf_event_open` unavailability errnos (`EACCES`, `EPERM`, `ENOENT`, `ENODEV`, `ENOSYS`, `EOPNOTSUPP`) from unexpected open errors rather than silently turning every error at `oracle.rs:503-506` into `Ok(None)`.
2. **Bare-metal hybrid Intel investigation:**
   - Run targeted repro and stress runs on a bare-metal hybrid Intel Linux host (e.g. Intel Core Ultra 7 270K Plus), exercising both `cpu_core` and `cpu_atom` via `taskset` and normal `quest gate just ci` (never artificial host CPU loaders like `stress`/`stress-ng`) while observing page faults, context switches, and interrupts to isolate the exact source of the +1.
   - Escalate to the maintainer rather than silently weakening coverage or assertions if bare-metal investigation uncovers either (a) an unfixable Intel silicon erratum on `cpu_atom` requiring a `cpu_core`-only oracle pinning policy, or (b) irreducible asynchronous-interrupt +1 overcounts on both core types (never silently add retry-until-equal or `±1` tolerance).
3. **Tighten the x86-64 PMU harness and fix the verified root cause:**
   - Set `PINNED` (`1 << 2`) alongside `DISABLED | EXCLUDE_KERNEL | EXCLUDE_HV` and pass `PERF_FLAG_FD_CLOEXEC` (`1 << 3`) in `open_instructions_counter` (`oracle.rs:371-418`), matching `crates/cargo-swole/src/perf.rs:43-61, 421-467`.
   - Reuse one perf FD across `block` and `empty` (eliminating the second independent open at `oracle.rs:454-460, 511`)—issuing `PERF_EVENT_IOC_RESET` (or subtracting successive raw counts) and differencing `time_enabled`/`time_running` per read since `PERF_EVENT_IOC_RESET` does not clear timing totals—and narrow `count_with_counter` (`oracle.rs:439-451`) from `libc::ioctl` calls to raw inline-asm `syscall` enable/disable bracketing directly around `native_with_rsp` (`oracle.rs:252-300`), matching PR `#606`'s ARM64 `instructions_u` oracle.
   - Apply the minimal sound fix for the verified root cause while strictly preserving exact `instructions == expected_ir` equality and fail-closed multiplexing refusal.
4. **Automated proofs & verification:**
   - Add unit tests for the fail-closed counter checks and diagnostic formatting (multiplexing `time_running != time_enabled`, zero `time_enabled`, pinned-unschedulable EOF `read == 0`, shim-exceeded-block, and unavailability vs unexpected `perf_event_open` error classification).
   - Validate with repeated full parallel `nix develop --command quest gate just ci` runs across both `cpu_core` and `cpu_atom` on bare-metal hybrid Intel hardware, recording hardware details, repro findings, and run counts in PR `## Validation`.

## Closes

- [#608](https://github.com/kixel-ai/swole/issues/608)

## Related

- [swolesim-oracle-exec-isolation](/quest/m2/swolesim-oracle-exec-isolation.md) - both modify `crates/swolesim/src/test/oracle.rs` (including `PERF_FLAG_FD_CLOEXEC` at `oracle.rs:412` and the lock around `oracle.rs:468-469`); keep PMU edits localized to `oracle.rs:326-525` and `2605-2620`

## Hosts

- linux
- x86_64 - bare-metal hybrid Intel hardware PMU required for repro and verification
