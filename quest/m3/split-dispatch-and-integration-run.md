# [S] Split swolesim/dispatch.rs and tests/integration/run.rs by domain

## Goal

Split the two highest-churn monolithic Rust files in `cargo-swole` (`crates/cargo-swole/src/swolesim/dispatch.rs` and `crates/cargo-swole/tests/integration/run.rs`) into domain-focused submodules with zero behavioral change, reducing rebase conflicts across concurrent PRs once `m2` finishes.

Non-goals: splitting `docs/reference.md` (which `AGENTS.md` treats as the single full spec for agents); changing any runtime behavior, test coverage, or `sim` fingerprints.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ place a pure mechanical split of `swolesim/dispatch.rs` and `tests/integration/run.rs` in `m3` (so it runs cleanly after `m2`'s active quests without causing mid-milestone conflict storms) and keep `docs/reference.md` unified (rejected: splitting `docs/reference.md` across multiple files; scheduling the split in `m2` alongside active `dispatch.rs` and `run.rs` feature PRs).

Implementation guidance:

- **Split `crates/cargo-swole/src/swolesim/dispatch.rs` into `dispatch/` submodules:**
  - Keep the top-level dispatch loop and `Dbt` struct in `dispatch/mod.rs` (moving existing `dispatch/test.rs` alongside it), and extract cohesive syscall-family submodules (e.g., `dispatch/mem.rs` for `mmap`/`mremap`/`munmap`/`mprotect`/`madvise`/`brk`, `dispatch/fs.rs` for path/fd/stat/readlink/virtual-file calls, `dispatch/proc.rs` for clone/futex/rlimit/signals/process queries, `dispatch/time.rs` for clocks/random/sleep).
  - Keep visibility `pub(super)` / module-private with zero behavioral change.
- **Split `crates/cargo-swole/tests/integration/run.rs` into `tests/integration/run/` submodules:**
  - Follow the pattern already established by `tests/integration/run/reactor.rs` and `tests/integration/run/uring.rs`: keep shared fixture helpers in `run.rs` (or `run/mod.rs`) and group tests into domain submodules (e.g., CLI/filtering, SwoleSim syscalls & signals, heap/allocation sites, compare/attribution, recorded counters & hardware pinning).
  - Keep the merged single integration test binary (`tests/integration.rs`) intact per [kixel-ai/swole#332](https://github.com/kixel-ai/swole/pull/332).
- **Verification:** Confirm `just ci` passes with identical test counts and zero behavioral diffs.

## Required

- [m2](/quest/m2/README.md) - runs after `m2`'s active `dispatch.rs` and `run.rs` work lands
