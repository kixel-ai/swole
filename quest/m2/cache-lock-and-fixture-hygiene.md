# [S] Eliminate warm preload lock contention, fix Windows sweep race, and wire new fixture tests

## Goal

Warm `preload` cache hits avoid reading the full shared library twice or taking an exclusive host lock across concurrent runs, Windows `sweep_worktrees` cannot put a compare lock file into `STATUS_DELETE_PENDING` while concurrent compares open it, and the newly added integration tests from [#531](https://github.com/kixel-ai/swole/pull/531) and [#533](https://github.com/kixel-ai/swole/pull/533) reuse the shared fixture target (and non-timing bench isolation from [#544](https://github.com/kixel-ai/swole/pull/544)).

Non-goals: reverting [#537](https://github.com/kixel-ai/swole/pull/537), [#539](https://github.com/kixel-ai/swole/pull/539), or [#544](https://github.com/kixel-ai/swole/pull/544), or changing cache key formats, retention windows (14 days / 7 days / 10 minutes), or `sim` fingerprints.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` after 24h PR audit): ✅ keep [#544](https://github.com/kixel-ai/swole/pull/544) and plan this parallel `[S]` cleanup quest in `m2` (unblocked from [announce-swole](/quest/m2/announce-swole.md)) to fix the warm preload lock regression and Windows race from [#539](https://github.com/kixel-ai/swole/pull/539) and wire [#531](https://github.com/kixel-ai/swole/pull/531)/[#533](https://github.com/kixel-ai/swole/pull/533)'s tests into [#537](https://github.com/kixel-ai/swole/pull/537)/[#544](https://github.com/kixel-ai/swole/pull/544)'s helpers (rejected: reverting `#544`; leaving warm preload exclusive locking and Windows race unaddressed).

1. **Avoid double reads and exclusive locking on warm preload hits (`crates/cargo-swole/src/preload.rs`):**
   - In `write_at()` (`preload.rs:66-122`), replace the unconditional `fs::read(&path)` + exclusive `lock()` + second `fs::read(&path)` path on hits:
     - First try a shared lock (`lock_shared`, wrapped with `LockedFile` so drop unlocks cleanly) on `{name}.lock`; if `&path` matches `library` (one read) and its mtime is fresher than `REFRESH_EVERY` (10 minutes), return `Ok(path)` immediately without taking an exclusive lock.
     - Only drop the shared lock and acquire an exclusive `flock` when installing a missing/mismatched library, refreshing an mtime older than `REFRESH_EVERY`, or pruning expired siblings (`clean_old`), preserving the serialization between refresh and eviction.
     - Preserve the fallback that still returns `Ok(path)` if `{name}.lock` cannot be opened/locked in a read-only cache where `&path` already matches `library`.
   - Add unit tests in `crates/cargo-swole/src/preload/test.rs` confirming concurrent warm hits share the lock while a stale hit still refreshes mtime and an install still prunes expired siblings.
2. **Fix Windows `STATUS_DELETE_PENDING` lock-unlink race in `sweep_worktrees` (`crates/cargo-swole/src/compare.rs`):**
   - On Unix, keep the exact current unlink-while-locked + `still_named` (`nlink() != 0`) protocol so a waiting compare never sees a half-removed worktree.
   - On Windows (`compare.rs:1125-1143`), open `&name` in `sweep_worktrees` with `FILE_SHARE_READ | FILE_SHARE_WRITE` (matching `Repo::lock`), remove the directory while holding the lock, then drop `lock` *before* best-effort `fs::remove_file(name)`—eliminating the `STATUS_DELETE_PENDING` window where concurrent `Repo::lock()` opens fail with `PermissionDenied`. Because `remove_dir_all(&path)` has already completed before `drop(lock)`, any concurrent opener either creates a fresh worktree or harmlessly denies `remove_file` via its share mode.
   - Add a unit test in `crates/cargo-swole/src/compare/test.rs` covering the sweep lock cleanup path (and verify Windows cross-clippy passes).
3. **Wire new integration tests into shared fixtures (`crates/cargo-swole/tests/integration/`):**
   - Update `checks_counter_declarations_before_output` (`crates/cargo-swole/tests/integration/bench.rs:495-530`, added by `#531`) to use `common::fixture()` and `common::non_timing()` (synthetic counter-declaration tests make no wall-clock assertions).
   - Update `swolesim_rejects_constant_returns_but_keeps_tiny_work` (`crates/cargo-swole/tests/integration/run.rs:4613-4685`, added by `#533`) to use `common::fixture()` with a unique package name (`repo.name()`). Keep `fixture-cargo.sh`'s shared `$CARGO_TARGET_DIR/base` untouched so `#537`'s base dependency sharing remains intact while unique package names prevent artifact collisions.
4. **Validate:**
   - Run `just ci` in `nix develop`.

## Related

- [Guard mbx scheduling under narrowed CPU affinity and clean up SwoleSim worker pinning](/quest/m2/mbx-affinity-guard-and-worker-pinning.md) - parallel follow-up fixing the `#546` production root cause
