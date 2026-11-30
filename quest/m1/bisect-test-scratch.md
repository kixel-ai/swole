# [XS] The bisect test removes its scratch repository when it passes

## Goal

`crates/cargo-swole/tests/bisect.rs` removes its scratch repository under the target's tmp dir when it passes, as every other cargo-swole integration test does, so `quest worktree release` and `remove` accept a checkout after `just ci`. A failing test still keeps its directory for debugging.

## Plan

Decided 2026-11-29 (maintainer, `/quest-plan` closing kixel-ai/swole's `/quest-run`): ✅ plan it as an XS quest in m1 (rejected: deleting `target/tmp` by hand).

- [kixel-ai/swole#76](https://github.com/kixel-ai/swole/pull/76) (`swole bisect`) landed with its own `scratch()`, which never removes `bisect/repo`, while [kixel-ai/swole#84](https://github.com/kixel-ai/swole/pull/84) moved the other tests onto the shared guard in `tests/common/mod.rs` that removes a directory once its test passes. The 2026-11-29 run found `target/tmp/bisect/repo` left in every checkout that ran `just ci` after both landed, and `quest worktree remove` refused each one.
- Replace `bisect.rs`'s `scratch()` with `common::scratch`, keeping the base worktree it builds in under the scratch directory or in its own guard, so nothing the test makes outlives a pass.
- Check: after `just ci` passes, `target/tmp` holds no `.git` (`find target/tmp -name .git` prints nothing), and `quest worktree release` accepts the checkout.
- [kixel-ai/swole#56](https://github.com/kixel-ai/swole/pull/56)'s `tests/test.rs` already uses the shared guard.
