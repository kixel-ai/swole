# [S] Fold single-caller task_cache.rs into test/

## Goal

Collapse the three stacked pass-through cache wrappers (`test/cache::Cache` -> `test/cache::Store` -> `task_cache::TaskCache`) left behind after `sim` result caching was deleted by folding `crates/cargo-swole/src/task_cache.rs` into `crates/cargo-swole/src/test/`.

Non-goals: extracting a new shared Cargo build-input abstraction across `inputs.rs` and `test/packages.rs` (they already share `ArtifactDirs` and `build_script_output`); deleting or Cargo-feature-gating `swole test` / `swole check` (kept active and unconditional after `kixel-ai/rust2` archived, used by `moq-dev/kodecs`, with `landlock`/`enumflags2` dependency weight tracked separately in [audit-deps](/quest/m3/audit-deps.md)); changing `mbx-cache` v1 wire protocol or invalidating existing `swole-test-v2` cache entries.

## Plan

Decided 2026-12-26 (maintainer prune review on PR #482, W8-P6): ✅ trim this quest to `[S]` — fold dead single-caller `src/task_cache.rs` into `src/test/` (deleting the 3-layer pass-through wrapper) and drop extracting a new shared Cargo build-input abstraction across `inputs.rs` and `test/packages.rs` (rejected: adding a new Cargo build-input abstraction coupling `sim` and `swole test` lifecycles; adding a Cargo feature matrix on `cargo-swole` for `swole test`/`check`).

Implementation guidance:

- **Fold `src/task_cache.rs` into `src/test/` and remove pass-through wrapper layers:**
  - Since [kixel-ai/swole#336](https://github.com/kixel-ai/swole/pull/336) deleted `sim` result caching, `crates/cargo-swole/src/task_cache.rs` (`TaskCache`, generic over `adapter: &'static str` and validation closures) has only one caller: `crates/cargo-swole/src/test/cache.rs::Store`, which wraps `TaskCache` to add `Roots`, and is wrapped again by `test/cache.rs::Cache`.
  - Move `task_cache.rs`'s local+remote blob/manifest persistence into `src/test/` (deleting the standalone top-level `src/task_cache.rs` module and the unused multi-adapter indirection), and collapse the `Cache -> Store -> TaskCache -> inner Store` stack into one concrete store with clear batch and package-manifest operations while keeping `mbx-cache` v1 action descriptors and `swole-test-v2` digests bit-compatible.
- **Verification:**
  - Keep unit tests verifying identical `swole-test-v2` action descriptors, remote/local blob lookup, and sweep/eviction behavior.
  - Confirm `just ci` passes with identical `swole test` cache hit/miss behavior.

## Related

- [agent-skill](/quest/m2/agent-skill.md)
- [audit-deps](/quest/m3/audit-deps.md)
