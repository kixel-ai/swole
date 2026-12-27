# [M] Extract swolesim into its own workspace crate

## Goal

`crates/cargo-swole/src/swolesim/` lives in its own workspace library crate `crates/swolesim/` with a clean, narrow public API and zero back-dependencies on `cargo-swole`, isolating unsafe x86-64 JIT, loader, and signal-handling code and speeding up `cargo-swole` iteration.

## Plan

Decided 2026-12-27 (maintainer, `/quest-plan` and PR #519 review): ✅ extract `swolesim` into `crates/swolesim/` after pruning archived `rust2` quirks and publish it on crates.io in `.release-plz.toml`'s `swole` version group, pinned with an exact `=<version>` requirement in `crates/cargo-swole/Cargo.toml` (matching how `swole` pins `swole-macros` so the internal simulator API carries no semver lock-in), with a one-time manual initial crates.io publish per `CONTRIBUTING.md` (rejected: keeping `swolesim` as a decoupled module inside `cargo-swole` without a new crates.io crate; dropping this quest).

Design boundaries:

- Move `crates/cargo-swole/src/swolesim/` into `crates/swolesim/` (`x86_64` Linux library crate; on other targets either gate the crate dependency under `[target.'cfg(all(target_os = "linux", target_arch = "x86_64"))'.dependencies]` in `crates/cargo-swole/Cargo.toml` or expose an empty cfg-gated crate so `cargo clippy --workspace --target x86_64-pc-windows-msvc` stays clean — verify the Windows cross-clippy check in `just check` passes).
- Break all current back-imports from `swolesim` into `cargo-swole` (`crate::callgrind`, `crate::inputs`, `crate::sites`, `crate::fingerprint`, `crate::protocol`, `crate::perf`, `crate::lifecycle`, `crate::heap`, `crate::recorded`):
  - Keep `crates/swolesim` focused strictly on loading, translating, simulating, observing inputs, symbolizing, and writing/returning raw `Dump` / `Report` / `Observations` / `Cpuid` data types plus the worker entry point (`swolesim::worker()`).
  - Keep a thin adapter module in `crates/cargo-swole/src/sim.rs` (or `swolesim.rs`) that converts `swolesim` reports into `cargo-swole`'s `Job`, `Found`, `callgrind::Costs`, `inputs::Trace`, `sites::Frame`, and `fingerprint` types and spawns the worker process.
- Dependencies: declare `iced-x86` and `memmap2` as normal `[dependencies]` of `crates/swolesim/Cargo.toml` (SwoleSim's `loader.rs`, `mem.rs`, `state.rs`, `signal.rs`, and `symbols.rs` use `memmap2` in production, not only in tests). Share `iced-x86` (still needed by `cargo-swole/src/inspect/disasm.rs`) and `memmap2` (still needed by `cargo-swole/src/test/` until `remove-from-swole.md` lands) via `[workspace.dependencies]`.
- Publishing: add `swolesim` to `.release-plz.toml`'s `swole` version group, pin `swolesim = { path = "../swolesim", version = "=<workspace-version>" }` in `crates/cargo-swole/Cargo.toml` (matching `swole`'s exact pin of `swole-macros`, with a clear comment that the crate is an internal companion to `cargo-swole`), and file a follow-up GitHub issue (per `CONTRIBUTING.md`) reminding the maintainer to publish `swolesim`'s initial version to crates.io by hand before the next `release-plz` publish runs (trusted publishing cannot create a brand-new crate).
- Keep all `sim` fingerprints, `BACKEND`, `EVENTS`, `POLICY`, and repeatability tests byte-identical. Verify `just ci` passes.

## Required

- [swolesim-boundary-and-prune](/quest/m2/swolesim-boundary-and-prune.md) - prune archived `rust2` quirks before moving files and defining the crate boundary
