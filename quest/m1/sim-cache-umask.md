# [S] Ignore umask-only permission bits in sim's shared pre-build cache

## Goal

`sim`'s shared pre-build cache (`sim_cache.rs`) normalizes file and directory permission observations on Cargo build inputs so checkouts written under different umasks (such as `0002` vs `0022`) share pre-build cache hits, while still invalidating on executable-bit changes and keeping full mode observations in `swole test`'s cache.

Non-goals: ignoring permission bits in `swole test`'s cache (where tests can inspect file modes); changing benchmark-runtime file observations recorded by the `sim` preload.

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#249](https://github.com/kixel-ai/swole/issues/249)):

- ✅ Normalize only `sim`'s build-input observations (`test/packages.rs`'s `sim_inputs` and `sim_cache.rs`'s `before_build` re-verification) to the owner executable bit on regular files and omit umask-affected mode bits on directories, bumping the pre-build index schema version (rejected: globally dropping mode bits in `test/cache.rs`, which would weaken `swole test`'s cache; accepting permanent cross-umask cache misses between `0002` developer shells and `0022` `nix develop` / compare checkouts).

Found while fixing `sim_shares_contents_across_checkouts` in [PR #222](https://github.com/kixel-ai/swole/pull/222).

Implementation guidance:

- In `crates/cargo-swole/src/test/cache.rs`, keep `held(path, listing)` recording full `metadata.mode() & 0o7777` for `swole test`, and add a build-input observation mode (used by `sim_inputs` in `test/packages.rs` and `before_build` verification in `sim_cache.rs`) that:
  - for regular files, records `file:<hash>:<len>:<exec>` where `<exec>` is `x` when `(mode & 0o100) != 0` and `-` otherwise (matching what Git tracks),
  - for directories (plain and listing), omits the umask-dependent mode bits while keeping existence, directory type, and the sorted entry-name/type digest,
  - keeps symlinks, missing entries, and special files observed faithfully.
- Bump `INDEX` in `crates/cargo-swole/src/sim_cache.rs` from `swole-sim-pkg-v2` to `swole-sim-pkg-v3` so old full-mode index entries never mix with normalized entries.
- Add tests verifying:
  - two checkouts of the same commit with `0664`/`0775` vs `0644`/`0755` share a `sim` pre-build cache hit,
  - toggling the executable bit (`chmod +x`) on a build input invalidates the `sim` pre-build cache,
  - `swole test`'s cache still invalidates when a test-observed file changes mode from `0644` to `0664`.

## Closes

- [#249](https://github.com/kixel-ai/swole/issues/249)
