# [XS] Scrub SWOLE_HEAP in Launch::command

## Goal

Scrub `SWOLE_HEAP` in `crates/cargo-swole/src/cargo.rs` (`Launch::command`) via one shared harness env-var list so a caller's stray `SWOLE_HEAP=1` does not fail counts with the interposer error.

Non-goals: fixing `cores::recover` (superseded by [simplify-cores-and-timing](/quest/m0/prune/simplify-cores-and-timing.md), which deletes `cores::recover`); carrying forward the rest of the retired 2026-11-29 `simplify-runner` refactor list; changing any CLI flag, report field, or `sim` fingerprint.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ extract these two still-live bugs into an `[XS]` `m1` quest and delete the stale `simplify-runner.md` refactor grab-bag so the next `audit-code` run evaluates only code that survives `swole-sim` and open refactors (rejected: putting the fix in `m0`; keeping all ~25 stale refactor items in `simplify-runner.md`).

Implementation guidance:

- In `crates/cargo-swole/src/cargo.rs` (`Launch::command`, around line 110) and `crates/cargo-swole/src/lib.rs`'s Valgrind launch, scrub `SWOLE_HEAP` alongside the other internal harness variables using one shared constant list (avoiding duplicate `"SWOLE_PROFILE"` / `"SWOLE_LIST"` / `"SWOLE_HEAP"` literals across `cargo.rs`, `bench.rs`, `heap.rs`, and `lib.rs`).
- Add a targeted test proving a caller environment with `SWOLE_HEAP=1` does not break a counted run.
