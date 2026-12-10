# [XS] Scrub SWOLE_HEAP in Launch::command and fix cores::recover error path

## Goal

Fix two latent runner bugs extracted from the retired `simplify-runner` backlog item: (1) scrub `SWOLE_HEAP` in `crates/cargo-swole/src/cargo.rs` (`Launch::command`) via one shared harness env-var list so a caller's stray `SWOLE_HEAP=1` does not fail counts with the interposer error, and (2) stop reusing `cores.rs`'s journal error closure when reading `policy/related_cpus` in `crates/cargo-swole/src/cores.rs` (`recover`) so read errors name the `related_cpus` path instead of the journal.

Non-goals: carrying forward the rest of the retired 2026-11-29 `simplify-runner` refactor list (overlapping open PRs and Valgrind code slated for deletion by [SwoleSim](/quest/m1/swole-sim/README.md)); changing any CLI flag, report field, or `sim` fingerprint.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ extract these two still-live bugs into an `[XS]` `m1` quest and delete the stale `simplify-runner.md` refactor grab-bag so the next `audit-code` run evaluates only code that survives `swole-sim` and open refactors (rejected: putting the fix in `m0`; keeping all ~25 stale refactor items in `simplify-runner.md`).

Implementation guidance:

- In `crates/cargo-swole/src/cargo.rs` (`Launch::command`, around line 110) and `crates/cargo-swole/src/lib.rs`'s Valgrind launch, scrub `SWOLE_HEAP` alongside the other internal harness variables using one shared constant list (avoiding duplicate `"SWOLE_PROFILE"` / `"SWOLE_LIST"` / `"SWOLE_HEAP"` literals across `cargo.rs`, `bench.rs`, `heap.rs`, and `lib.rs`).
- In `crates/cargo-swole/src/cores.rs` (`recover`, around line 683), format `std::fs::read_to_string(policy.join("related_cpus"))` errors with the `related_cpus` path (matching `perf::read` / `eligible`) instead of reusing the journal file's `read` error closure.
- Add targeted tests proving a caller environment with `SWOLE_HEAP=1` does not break a counted run and an unreadable `policy/related_cpus` during `recover` names `related_cpus` in its error.
