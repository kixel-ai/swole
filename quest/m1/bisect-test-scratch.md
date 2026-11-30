# [XS] The bisect and scaling tests remove their scratch repositories when they pass

## Goal

`crates/cargo-swole/tests/bisect.rs` and `crates/cargo-swole/tests/scaling.rs` remove their scratch repositories under the target's tmp dir when they pass, as the other cargo-swole integration tests do, so `quest worktree release` and `remove` accept a checkout after `just ci`. A failing test still keeps its directory for debugging.

## Plan

Decided 2026-11-29 (maintainer, `/quest-plan` closing kixel-ai/swole's `/quest-run`): ✅ plan it as an XS quest in m1 (rejected: deleting `target/tmp` by hand).

- [kixel-ai/swole#76](https://github.com/kixel-ai/swole/pull/76) (`swole bisect`) and [kixel-ai/swole#72](https://github.com/kixel-ai/swole/pull/72) (scaling) each landed with their own `scratch()`, which never removes the `repo` it builds, while [kixel-ai/swole#84](https://github.com/kixel-ai/swole/pull/84) moved the other tests onto the shared guard in `tests/common/mod.rs` that removes a directory once its test passes. The 2026-11-29 run found `target/tmp/bisect/repo` left in every checkout that ran `just ci` after these landed (`scaling/repo` leaks the same way), and `quest worktree remove` refused each one.
- Replace both files' `scratch()` with `common::scratch`. Each already keeps its `XDG_CACHE_HOME` (where the base worktree is built) and target dir under the scratch directory, so the guard removes everything the test makes on a pass.
- Check: after `just ci` passes, `target/tmp` holds no `.git` (`find target/tmp -name .git` prints nothing), and `quest worktree release` accepts the checkout.
- [kixel-ai/swole#56](https://github.com/kixel-ai/swole/pull/56) (open) adds `tests/test.rs` on the shared guard already.
