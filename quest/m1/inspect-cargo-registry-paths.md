# [S] Normalize and resolve remapped ${cargo_registry} DWARF paths in inspect

## Goal

`swole inspect` (both `sim` and `--native`) normalizes remapped `${cargo_registry}` DWARF source paths, including doubled `DW_AT_comp_dir` + filename joins such as `ring`'s pregenerated assembly, to `<crate>-<version>/<file>` in tables and resolves them against the build's Cargo registry root to display source text, without falling back across crate versions.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#272](https://github.com/kixel-ai/swole/issues/272)):

- ✅ Fix `${cargo_registry}` path normalization and lookup in `m1` (rejected: closing as not planned).

Found while measuring [kixel-ai/swole#266](https://github.com/kixel-ai/swole/pull/266) on `rind`'s `ring` benchmarks:

- In `crates/cargo-swole/src/inspect.rs:283-325`, `Tree::shown` strips `/registry/src/` (requiring a leading `/`) and `Tree::source` only expands `cargo::WORKSPACE` (`${workspace}`).
- When a build remaps the Cargo registry to `${cargo_registry}`, DWARF line tables for C/assembly units (such as `ring`'s `pregenerated/x86_64-mont5-elf.S`) can hold both a remapped `DW_AT_comp_dir` and a remapped file name starting with `${cargo_registry}/...`; because `${cargo_registry}` has no leading `/`, `addr2line`/`gimli` (and Callgrind) joins them into `${cargo_registry}/src/<index>/<crate>-<ver>/${cargo_registry}/src/<index>/<crate>-<ver>/<file>`.
- Fix this in `Tree` (`Tree::shown` and `Tree::source` in `crates/cargo-swole/src/inspect.rs`) so both `sim` inspect (which receives raw paths from Callgrind) and `--native` inspect share the exact same normalizer and lookup (do not fix it only in `profile.rs`/`addr2line`):
  - Recognize `${cargo_registry}` (and any repeated occurrence after joining onto a remapped `comp_dir`) as a rooted remap marker, taking the final `${cargo_registry}/...` suffix when doubled.
  - Display `${cargo_registry}/src/<index>/<crate>-<ver>/<rel>` as `<crate>-<ver>/<rel>`, stable across worktrees.
  - Resolve `${cargo_registry}/...` against the profiled build's Cargo registry root (`CARGO_HOME/registry` if set, else `~/.cargo/registry`) in `Tree::source` to read source text, returning empty text cleanly if that exact version's file is absent (never falling back to another version of the same crate).
- Add unit tests covering doubled `${cargo_registry}` paths, single `${cargo_registry}` paths, missing-source clean fallback, and ordinary relative and absolute-path controls.

## Closes

- [#272](https://github.com/kixel-ai/swole/issues/272)
