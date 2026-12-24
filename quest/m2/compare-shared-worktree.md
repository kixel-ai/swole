# [S] Share one compare worktree per repository

## Goal

`swole sim <base>`, `swole bench <base>`, and `swole inspect <bench> <base>` share one cached compare worktree (and `target/` directory) per Git repository under `~/.cache/swole` regardless of which linked worktree invokes them, stopping unbounded disk leaks across ephemeral agent worktrees.

Non-goals: introducing a multi-slot parallel worktree pool; changing single-tree (non-compare) build locations.

## Plan

Decided 2026-12-23 (maintainer, `/quest-plan`): ✅ key the compare worktree by canonical `--git-common-dir` so one shared worktree + `target/` serves every linked worktree of the same repository, serialized by `compare.rs`'s existing file lock (rejected: reusable multi-slot pool with 2–4 GiB per concurrent slot).

Implementation guidance:

- In `crates/cargo-swole/src/compare.rs` (`Repo::open` and `worktree`):
  - Resolve `git rev-parse --git-common-dir` (resolved relative to the invocation directory and canonicalized) and use that canonical path as the cache key passed to `worktree(...)` instead of `--show-toplevel`.
  - Derive the human-readable cache directory prefix (`{name}-{hash}`) from the repository name (e.g., parent directory of a `.git` common dir, or the bare repo directory name) rather than the ephemeral caller worktree directory name (`t3-...`).
  - Keep the cache-inside-repo guard checking both the caller's canonical `top` (`--show-toplevel`) and the main repository root (when the common dir is `<root>/.git`) so Cargo never reads a repository `.cargo/config.toml` above the cache.
  - Keep `rebase(&options.cargo, &real, &tree)` rebasing against the caller's canonical `top` (`real`) so `--manifest-path` inside a linked worktree still maps cleanly into the shared compare worktree.
  - Ensure `git worktree add` / repair handles an existing shared worktree invoked from a different linked worktree of the same repo cleanly.
- Add integration tests in `crates/cargo-swole/tests/integration/` verifying that two distinct linked worktrees of the same repository resolve to the exact same compare worktree path under `XDG_CACHE_HOME`, reuse its `target/` without creating a second worktree, and still reject `XDG_CACHE_HOME` inside either checkout.

## Closes

- [#413](https://github.com/kixel-ai/swole/issues/413)

## Related

- [announce-swole](/quest/m2/announce-swole.md)
