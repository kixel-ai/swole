# [M] Unify build flags and workspace path remapping

## Goal

`swole quick`, `swole sim`, and `swole bench` compile the same benchmark binary with unified debuginfo and workspace path-remapping `RUSTFLAGS`, `swole test` shares the same workspace path-remapping helper so binaries built from different checkout paths produce identical hashes across worktrees and hosts, and `swole compare` keeps its shared snapshot worktree for both sides while benefiting from unified flags and `mbx` compile reuse.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`):

- ✅ Unify debuginfo (`-Cdebuginfo=line-tables-only -Cstrip=none`, or `-Cdebuginfo=limited -Cstrip=none` if `addr2line` inline frames require it) across `quick`, `sim`, and `bench`, and apply workspace `--remap-path-prefix` across `quick`, `sim`, `bench`, and `swole test` (rejected: unifying debuginfo only while leaving path remapping to `mbx`; adding `swole check` or `swole build`).
- ✅ Keep `mbx` for `rustc` compile caching and managed targets; keep `swole` focused on Rust tests and benchmarks (rejected: replacing `mbx` with `swole`).
- Keep building and running both `<base>` and `<head>` in `compare`'s shared snapshot worktree (both for Cargo benchmarks and explicit `--program` / `--build` comparisons): `--remap-path-prefix` does not rewrite `env!("CARGO_MANIFEST_DIR")` or runtime `current_dir()`, so live-tree `<head>` execution would break `compare.rs`'s same-directory guarantee and snapshot-at-start isolation against mid-compare edits.

Caused by: [kixel-ai/swole#27](https://github.com/kixel-ai/swole/pull/27), which added `SYMBOLS = &["-Cdebuginfo=limited", "-Cstrip=none"]` in `bench.rs` while leaving `quick` and `sim` on `rustflags: &[]`, forcing a full release recompile when switching between modes.

Recommendations for the implementer:

- Emit the unified benchmark debuginfo flags and workspace `--remap-path-prefix=<workspace>=/workspace` from one shared build helper in `crates/cargo-swole/src/cargo.rs` used by `quick`, `sim`, and `bench`, and expose the workspace path-remapping part of that helper for `swole test` (skipping a duplicate workspace remap when `RUSTFLAGS` or `mbx`'s `share_workspace_root` already remaps it).
- Test `-Cdebuginfo=line-tables-only -Cstrip=none` against `profile.rs`'s `addr2line` inline-frame tests and Callgrind `fl=`/`fn=` attribution; keep `-Cdebuginfo=limited -Cstrip=none` uniformly across all three benchmark modes only if `line-tables-only` drops any required inline frame.
- Callgrind footprint ordering (`scope.rs`'s `record`) keeps only the profile's source files under the repository's top directory, by `strip_prefix` of that path: once the workspace remaps to `/workspace`, map that prefix back to the top (and its `fl=` paths are why unified debuginfo matters: a profile without debug info names none, so nothing is ordered).
- Keep `crates/cargo-swole/src/compare.rs` building and running both sides in its shared snapshot worktree (including `--program` and `--build` comparisons), relying on unified `RUSTFLAGS`, `mbx` compile reuse, and [cross-host `sim` caching](/quest/m1/sim-mbx-cache.md) for speed without sacrificing path-length parity or snapshot isolation.
- Verify with automated tests: switching between `quick`, `sim`, and `bench` triggers zero crate recompiles; building the same commit from two different checkout paths produces byte-identical benchmark binaries (and remapped debuginfo on dev/test builds) and bit-exact `sim` counts; Callgrind output includes `fl=` source-file paths even when a workspace profile sets `debug = false`.

## Related

- [Fast linker support and Cargo config rustflags merging](/quest/m0/fast-linker.md) - merges Cargo config rustflags and enables bundled `rust-lld` where not defaulted in the same build helper
- [Reuse verified local sim and quick results](/quest/m0/sim-result-reuse.md) - relies on path-reproducible `binary_hash` across worktrees
- [Cross-host content-addressed test-result caching via mbx-cache](/quest/m1/test/mbx-cache.md) - relies on path-reproducible `binary_hash` across worktrees and hosts
