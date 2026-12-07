# [S] Ignore umask-only permission bits in sim's shared pre-build cache

## Goal

`sim`'s shared pre-build cache (`sim_cache.rs`) normalizes file and directory permission observations on pure Cargo/rustc build inputs (`Cargo.toml`, `Cargo.lock`, workspace/target directory listings, and `rustc` dep-info sources) so checkouts written under different umasks (such as `0002` vs `0022`) share pre-build cache hits, while preserving full permission checks on `build.rs`-watched inputs (falling back to building and reusing by compiled executable hash when a build script's watched modes differ), invalidating on executable-bit changes, and keeping full mode observations in `swole test`'s cache.

Non-goals: ignoring permission bits in `swole test`'s cache (where tests can inspect file modes); dropping permission checks on arbitrary `build.rs`-watched paths (`tree()` / `rerun-if-changed`); changing benchmark-runtime file observations recorded by the `sim` preload.

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#249](https://github.com/kixel-ai/swole/issues/249)):

- ✅ Normalize only `sim`'s pure Cargo/rustc build-input observations (`Cargo.toml`, `Cargo.lock`, workspace/target dir listings, and `rustc` dep-info files in `test/packages.rs`'s `sim_inputs` and `sim_cache.rs`'s `before_build` re-verification) to the owner executable bit on regular files and omit umask-affected mode bits on directories, while keeping full mode observations on `build.rs`-watched `tree()` inputs and bumping the pre-build index schema version (rejected: globally dropping mode bits in `test/cache.rs`, which would weaken `swole test`'s cache; normalizing `build.rs`-watched paths, which could falsely hit before Cargo runs if a build script embeds a watched file's permission bits; accepting permanent cross-umask cache misses on standard crates between `0002` developer shells and `0022` `nix develop` / compare checkouts).

Found while fixing `sim_shares_contents_across_checkouts` in [PR #222](https://github.com/kixel-ai/swole/pull/222).

Implementation guidance:

- In `crates/cargo-swole/src/test/cache.rs`, keep `held(path, listing)` and `tree()` recording full `metadata.mode() & 0o7777` for `swole test` and for `build.rs`-watched paths (`rerun-if-changed` and default package trees in `test/packages.rs:670-730`). When a build script's watched file changes only in group/other mode bits, `before_build` safely misses so Cargo runs (warm via `mbx`) and `sim_cache`'s post-build lookup verifies the resulting executable's content hash before reusing exact counts.
- Add a normalized observation mode (`sim_source` / exec-bit-only) used strictly for pure Cargo/rustc inputs in `sim_inputs` and `before_build` re-verification (`Cargo.toml`, `Cargo.lock`, member/target directory listings, and `built.deps` dep-info source files) that:
  - for regular files, records `file:<hash>:<len>:<exec>` where `<exec>` is `x` when `(mode & 0o100) != 0` and `-` otherwise (matching what Git tracks),
  - for directories (plain and listing), omits the umask-dependent mode bits while keeping existence, directory type, and the sorted entry-name/type digest,
  - keeps symlinks, missing entries, and special files observed faithfully.
- Bump `INDEX` in `crates/cargo-swole/src/sim_cache.rs` from `swole-sim-pkg-v2` to `swole-sim-pkg-v3` so old full-mode index entries never mix with normalized entries.
- Add tests verifying:
  - two checkouts of the same commit with `0664`/`0775` vs `0644`/`0755` share a `sim` pre-build cache hit,
  - toggling the executable bit (`chmod +x`) on a build input invalidates the `sim` pre-build cache,
  - a package with a permission-sensitive `build.rs` (watching a fixture whose mode changes `0644` -> `0664` and embedding that mode) invalidates the pre-build cache rather than returning a stale count,
  - `swole test`'s cache still invalidates when a test-observed file changes mode from `0644` to `0664`.

## Closes

- [#249](https://github.com/kixel-ai/swole/issues/249)
