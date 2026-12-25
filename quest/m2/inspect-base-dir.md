# [S] Add --base-dir to swole inspect

## Goal

An agent can compare a benchmark's lines and instructions against a checkout it prepared itself via `swole inspect <benchmark> --base-dir <folder>` (mutually exclusive with `<base>`, labeled by path rather than commit), so benchmarks with fetched files outside Git can be inspected.

Non-goals: running setup hooks; changing `swole sim` or `swole bench`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-import`): ✅ add `--base-dir <folder>` on `swole inspect` only, mutually exclusive with `<base>`, labeled by path without setup hooks or changing `sim`/`bench` (rejected: `--base-dir` across `inspect`, `sim`, and `bench`; closing).

Implementation guidance:

- In `crates/cargo-swole/src/inspect.rs`:
  - Accept `--base-dir <folder>` (and `--base-dir=<folder>`) in `arguments`, mutually exclusive with `<base>` and with `--native`. Update `USAGE`.
  - Validate `--base-dir` up front and fail loud if the path is missing, unreadable, or not a directory.
  - Build and profile the prepared `--base-dir` checkout as-is via `measure(dir, cargo, Name::Whole(&name))` without calling `Checkout::new` (`crates/cargo-swole/src/compare.rs`), resetting, cleaning, creating a Git worktree, or caching under a commit; still apply `retarget` so the base builds into `<base-dir>/target` and never overwrites the head's executable under `CARGO_TARGET_DIR` or `--target-dir`.
  - Resolve Cargo selectors and `--manifest-path` against `--base-dir` (reusing the selector/manifest resolution in `compare.rs` without requiring a Git checkout).
  - Label base output and progress messages by path, never by commit.
- Update `docs/reference.md` (synopsis and `## Inspect`) to document `--base-dir <folder>`, mutual exclusion with `<base>` and `--native`, and path-labeled base results.
- Add unit and integration tests covering `--base-dir` against a prepared directory (including untracked/fetched files), mutual exclusion with `<base>` and `--native`, missing or non-directory `--base-dir` failure, and path-labeled output.
- Downstream context: once landed, `rattle2` (`snek/src/rs/inspect.rs`, `rattle2#131`) can pass `--base-dir` for its prepared upstream checkout and drop its refusal / `git worktree list` workaround.

## Closes

- [#440](https://github.com/kixel-ai/swole/issues/440)

## Related

- [compare-shared-worktree](/quest/m2/compare-shared-worktree.md) - shared compare worktree handling in `compare.rs`
- [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md) - also updates `inspect::arguments`
