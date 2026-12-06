# [S] Fix sim_shares_contents_across_checkouts failing when target is a symlink

## Goal

`cargo test --locked -p cargo-swole --test run sim_shares_contents_across_checkouts` passes in worktrees where `target` is a symlink (such as mbx's `/var/cache/mbx/targets/v1/...`), with `swole sim HEAD` reusing the cached build instead of rebuilding benchmarks on the `HEAD` side. Non-goal: skipping or loosening `tests/run.rs:3111`'s `assert!(!stderr.contains("building benchmarks"))` check.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ track the deterministic `main` regression in `m0` so releases and `.githooks/pre-push` (`just ci`) are unblocked (rejected: leaving [kixel-ai/swole#215](https://github.com/kixel-ai/swole/issues/215) untracked).

Culprit: [kixel-ai/swole#206](https://github.com/kixel-ai/swole/pull/206) (`24b51fc`, found by `.githooks/pre-push` `just ci` on a `quest/`-only branch).

Implementation guidance:

- Reproduce with `quest gate cargo test --locked -p cargo-swole --test run sim_shares_contents_across_checkouts` in a checkout whose `target` is a symlink to `/var/cache/mbx/targets/v1/...` (reproduces deterministically: the `HEAD` side of `run(&other, &cache_b, read, &["HEAD"], &[])` logs `swole: building benchmarks in /var/cache/mbx/targets/.../cache-b/swole/other-...` before `[reused]`, while the working-tree side immediately after skips the build and reuses).
- Trace why `sim_cache` misses the pre-build package replay on the `HEAD` compare worktree when `target` (and thus `common::tmpdir()` / `XDG_CACHE_HOME` / `other/custom-target`) traverses a symlink (compare canonical vs lexical workspace/path handling in `crates/cargo-swole/src/sim_cache.rs` and `crates/cargo-swole/src/test/packages.rs`, noting the similar symlink fix in [kixel-ai/swole#201](https://github.com/kixel-ai/swole/pull/201)).
- Fix the root cause so `sim` pre-build cache lookup hits cleanly across symlinked cache/worktree/target paths, and add a targeted regression test covering a symlinked target or cache root so the bug cannot regress even on non-mbx checkouts.

## Hosts

- linux - `swole sim` runs under Linux Valgrind Callgrind

## Closes

- [#215](https://github.com/kixel-ai/swole/issues/215)
