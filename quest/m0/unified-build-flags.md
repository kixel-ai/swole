# [M] Unify build flags, path remapping, and compare head builds

## Goal

`swole quick`, `swole sim`, and `swole bench` compile the same benchmark binary with unified debuginfo and workspace path-remapping `RUSTFLAGS`, `swole compare` reuses the working tree's `<head>` build instead of rebuilding it in `~/.cache/swole/`, and binaries built from different checkout paths produce identical hashes across worktrees and hosts.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`):

- ✅ Unify debuginfo (`-Cdebuginfo=line-tables-only -Cstrip=none`, or `-Cdebuginfo=limited -Cstrip=none` if `addr2line` inline frames require it) and workspace `--remap-path-prefix` across `quick`, `sim`, and `bench`, and reuse the working tree's `<head>` build in `compare` (rejected: unifying debuginfo only while leaving path remapping to `mbx` and keeping `compare`'s duplicate `<head>` build; adding `swole check` or `swole build`).
- ✅ Keep `mbx` for `rustc` compile caching and managed targets; keep `swole` focused on Rust tests and benchmarks (rejected: replacing `mbx` with `swole`).

Caused by: [kixel-ai/swole#27](https://github.com/kixel-ai/swole/pull/27), which added `SYMBOLS = &["-Cdebuginfo=limited", "-Cstrip=none"]` in `bench.rs` while leaving `quick` and `sim` on `rustflags: &[]`, forcing a full release recompile when switching between modes.

Recommendations for the implementer:

- Emit the unified debuginfo flags and workspace `--remap-path-prefix=<workspace>=/workspace` from one shared build helper in `crates/cargo-swole/src/cargo.rs` used by `quick`, `sim`, and `bench` (skipping a duplicate workspace remap when `RUSTFLAGS` or `mbx`'s `share_workspace_root` already remaps it).
- Test `-Cdebuginfo=line-tables-only -Cstrip=none` against `profile.rs`'s `addr2line` inline-frame tests and Callgrind `fl=`/`fn=` attribution; keep `-Cdebuginfo=limited -Cstrip=none` uniformly across all three modes only if `line-tables-only` drops any required inline frame.
- Update `crates/cargo-swole/src/compare.rs` so `<head>` builds in the caller's working tree (sharing the same remapped path prefix as `<base>`'s cache worktree) instead of checking out and rebuilding `<head>` inside `~/.cache/swole/`, while still snapshotting dirty working trees consistently for `<base>`/`<head>` selection.
- Verify with automated tests: switching between `quick`, `sim`, and `bench` triggers zero crate recompiles; building the same commit from two different checkout paths produces byte-identical benchmark binaries and bit-exact `sim` counts; Callgrind output includes `fl=` source-file paths even when a workspace profile sets `debug = false`.

## Related

- [Fast linker support and Cargo config rustflags merging](/quest/m0/fast-linker.md) - merges Cargo config rustflags and enables bundled `rust-lld` in the same build helper
- [Diff-scoped benchmark selection and Callgrind footprint ordering](/quest/m0/diff-selection.md) - relies on Callgrind `fl=` source-file paths
- [Reuse verified local sim and quick results](/quest/m0/sim-result-reuse.md) - relies on path-reproducible `binary_hash` across worktrees
- [Cross-host content-addressed test-result caching via mbx-cache](/quest/m1/test/mbx-cache.md) - relies on path-reproducible `binary_hash` across worktrees and hosts
