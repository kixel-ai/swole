# [M] Split SwoleSim architecture modules and remaining monoliths

## Goal

Eliminate the asymmetric `#[cfg(target_arch)]` and `include!()` tangles across `crates/swolesim` and break up the highest-churn monoliths (`aarch64/mod.rs` at 2,476 LOC, `dispatch/mod.rs` at 1,789 LOC, `signal.rs` at 918 LOC, and `cargo-swole/src/lib.rs` at 2,916 LOC) into clean, symmetric, single-responsibility modules with zero behavior, fingerprint, or schema changes.

Non-goals: changing runtime semantics, CLI flags, schemas, or fingerprints; splitting frozen `cargo.rs`, `compare.rs`, `test.rs`, or `tests/integration/run.rs` (kept untouched per the 2026-12-30 decision).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Plan one `m3` `[M]` structural refactor quest to make `swolesim`'s x86-64/AArch64 layout symmetric, eliminate `include!()` hacks, and split `aarch64/mod.rs` and `cargo-swole/src/lib.rs` after `m2` soundness/revert quests settle (rejected: skipping monolith splits; splitting frozen `cargo.rs`/`compare.rs`).

Implementation steps:

1. **Make `swolesim` arch dispatch and signal modules symmetric:**
   - Extract x86-64 execution, exit handling, and special-instruction dispatch out of `crates/swolesim/src/dispatch/mod.rs` (currently 47 `target_arch` cfgs) into `crates/swolesim/src/dispatch/x86.rs` mirroring `dispatch/arm.rs`.
   - Move `futex` and `clone` out of `dispatch/mod.rs` into `dispatch/syscall.rs` / `thread.rs`, and extract `dump()`/`detail()` reporting into `dispatch/report.rs`.
   - Extract x86-64 and AArch64 signal frame/delivery code out of `crates/swolesim/src/signal.rs` (currently 30 `target_arch` cfgs plus `include!("aarch64/linux/delivery.rs")`) into `crates/swolesim/src/signal/mod.rs`, `signal/x86.rs`, and `signal/arm.rs`.
   - Replace `include!("implementation.rs")`, `include!("cpuid.rs")`, and `include!("x86_state.rs")` with normal `mod` declarations (`implementation.rs` split into protocol DTOs vs worker bootstrap where clean).

2. **Split `crates/swolesim/src/aarch64/mod.rs` (2,476 LOC):**
   - Break `aarch64/mod.rs` into focused submodules (e.g. `block.rs`, `monitor.rs`, `reloc.rs`, `trace_emit.rs`) keeping the public surface of `crate::aarch64` small and readable.

3. **Trim `crates/cargo-swole/src/lib.rs` (2,916 LOC):**
   - After `/quest/m2/revert-swolesim-zygote.md` removes the zygote scheduler from `lib.rs`, extract `Launch` staging/padding (`launch.rs`) and CLI option parsing (`cli.rs`) out of `crates/cargo-swole/src/lib.rs` so `lib.rs` focuses on top-level orchestration.

4. **Verify:** pure refactor — confirm zero changes to emitted reports, schemas, `BACKEND`/`EVENTS`/`POLICY`, or `azure-arm.txt`, and pass `nix develop --command quest gate just ci` on both x86-64 Linux and `aarch64-unknown-linux-gnu`.

## Hosts

- linux
- x86_64
- aarch64

## Required

- [revert-swolesim-zygote](/quest/m2/revert-swolesim-zygote.md) - deletes zygote plumbing from `lib.rs` and `dispatch/mod.rs` first
- [aarch64-translator-and-runtime-soundness](/quest/m2/aarch64-translator-and-runtime-soundness.md) - fixes AArch64 translator bugs in `aarch64/mod.rs` first

## Related

- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - follows this split on `aarch64/` and `dispatch/arm.rs`
