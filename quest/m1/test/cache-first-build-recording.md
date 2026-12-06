# [XS] Record a fresh checkout's first swole test build

## Goal

A fresh checkout's first `swole test` build records its package manifest without printing `"changed while this one built"` or wasting a second build when Cargo creates `target/` or a missing `Cargo.lock` in the workspace root, while still rejecting any real transient input that appears and disappears while Cargo builds. Non-goal: ignoring workspace directory `ctime` changes during the Cargo build itself.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ settle Cargo's own first-run workspace writes before `Cache::unsettled`'s observation window (`since`) so fresh checkouts record their first build cleanly (rejected: accepting the wasted first build on every fresh worktree/CI checkout).

Implementation guidance:

- Match `crates/cargo-swole/src/sim_cache.rs:168-174` in `crates/cargo-swole/src/test.rs:406-425`: before capturing `since = SystemTime::now()`, pre-create an in-workspace `target` directory when absent, and when `Cargo.lock` is absent (and the invocation allows creating it, honoring `--locked`/`--frozen`/`--offline` and Cargo config), resolve/write `Cargo.lock` first (e.g. via `cargo generate-lockfile` or `cargo metadata --format-version 1`).
- Keep `Cache::unsettled` (`crates/cargo-swole/src/test/cache.rs:609-642`) strictly fail-closed during the build window so a transient absent input (such as a `benches/` directory created and deleted mid-build) is still caught.
- Add tests covering: (a) a fresh checkout missing `target/` records its first build and replays on the second run, (b) a fresh checkout missing `Cargo.lock` records its first build (and respects `--locked`), and (c) a transient absent-input control (`benches/` appearing and disappearing during build) still fails closed without recording.

## Closes

- [#200](https://github.com/kixel-ai/swole/issues/200)
