# [S] Delete bench build export/import and sharding flags

## Goal

Remove `swole bench --save-builds` / `--base-builds` (`crates/cargo-swole/src/bench_builds.rs`) and `swole bench --shard` / `--merge` (`crates/cargo-swole/src/shard.rs`) along with their CLI options, report fields (`shard`, `head_tree`), tests, and documentation.

Non-goals: changing paired `swole bench <base>` execution or `--benchmarks` / Cargo `-p` / `--bench` target selection.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Delete both `--save-builds`/`--base-builds` (`bench_builds.rs`, 1,027 LOC) and `--shard`/`--merge` (`shard.rs`, 687 LOC) (rejected: keeping `--shard`/`--merge` only; keeping `--save-builds`/`--base-builds` only; keeping both). Zero internal repos use either flag; consumers split CI by Cargo targets and rely on Nix/`mbx` build caching.

Implementation guidance:

- Delete `crates/cargo-swole/src/bench_builds.rs` and `crates/cargo-swole/src/shard.rs`.
- Remove `--save-builds`, `--base-builds`, `--shard`, and `--merge` parsing and dispatch from `crates/cargo-swole/src/lib.rs`, `bench.rs`, `compare.rs`, `cargo.rs`, and `metrics.rs` (including shard-only report serialization fields).
- Delete their tests in `crates/cargo-swole/tests/bench.rs` and remove their sections from `docs/reference.md` and CLI `USAGE`.
- Verify `just ci` passes cleanly.
