# [M] Enable swole sim and inspect on aarch64 Linux

## Goal

Enable production `swole sim` and `swole inspect` (simulated mode) on `aarch64-unknown-linux-gnu` with full bit-exact repeatability, AArch64 fingerprinting (`AT_HWCAP`/`AT_HWCAP2`), explicit guest thread/`clone`/signal handling, updated `doctor`/docs, and verified runs on `swole`'s fixture suite, `moq-net` `varint`, and `rind` `sha2`.

Non-goals: `swole inspect --native` on ARM64 (remains fail-closed without precise PEBS/IBS-equivalent sampling), Apple Silicon macOS `sim` (separate post-Linux quests), or changing `SWOLE_PROTOCOL` / public `#[bench]` syntax.

## Plan

1. **Harness and runner enablement:**
   - Widen the ARM64 client-request and `swolesim()` gates in `crates/swole` and `crates/cargo-swole` to support `aarch64-unknown-linux-gnu` alongside `x86_64-unknown-linux-gnu`.
   - Make guest threads (`clone`) and futex/synchronization explicit and tested on AArch64 (failing closed on any unproven multi-thread edge case; ARM64 signal-frame recovery is delivered by `linux-loader` and proved by `differential-and-ci`).
   - Include pinned AArch64 `AT_HWCAP` / `AT_HWCAP2` and backend/policy identifiers in the `sim` fingerprint and `swole doctor` output.
2. **Disassembly and docs:**
   - Wire AArch64 disassembly for `swole inspect` (without bloating `crates/swole`), and update `docs/reference.md`, `README.md`, and `skills/swole/SKILL.md` to document `aarch64-unknown-linux-gnu` `sim` and `inspect` support.
3. **End-to-end validation:**
   - Run full `just ci` on both `aarch64-unknown-linux-gnu` and `x86_64-unknown-linux-gnu`.
   - Validate bit-exact repeatability (including ASLR/path/env perturbation) on `crates/swole/benches/fixture.rs`, `moq-net` `varint`, and `rind` `sha2` on native ARM64 Linux (`azure-arm`).

## Required

- [differential-and-ci](/quest/m3/swolesim-aarch64/differential-and-ci.md) - differential oracle, decoder fuzzing, and ARM repeatability gates must pass before exposing `sim` on ARM64

## Hosts

- linux
- aarch64
