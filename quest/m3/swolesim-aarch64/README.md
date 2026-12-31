# Linux AArch64 SwoleSim

## Goal

Ship deterministic `swole sim` and `swole inspect` on `aarch64-unknown-linux-gnu` via a same-ISA ARM64 SwoleSim backend proved by differential native execution, decoder fuzzing, and ARM Linux repeatability CI, keeping the translator core cleanly separated from Linux OS plumbing so Apple Silicon can share it later.

Non-goals: Apple Silicon Mach-O/dyld/`MAP_JIT` loading and macOS enablement (deferred to separate follow-up quests after Linux AArch64 lands), general-purpose Linux emulation beyond Rust benchmarks and `moq`'s existing reactor, or SVE/SME execution in v1 (pin baseline features and refuse unsupported vector state fail-closed).

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` after 24h PR audit, following [docs/sim-aarch64.md](/docs/sim-aarch64.md)):

- ✅ Plan the Linux AArch64 `SwoleSim` epic in `m3` as four ordered quests—[core](/quest/m3/swolesim-aarch64/core.md) (with an upfront Step-1 register-preservation proof on compiled ARM64 code), [linux-loader](/quest/m3/swolesim-aarch64/linux-loader.md), [differential-and-ci](/quest/m3/swolesim-aarch64/differential-and-ci.md), and [enable](/quest/m3/swolesim-aarch64/enable.md)—and defer Apple Silicon loader/integration quests until Linux lands (rejected: planning only the core quest; planning all 7 Linux + Apple Silicon quests upfront; deferring AArch64 planning until after `v0.5.0`).
