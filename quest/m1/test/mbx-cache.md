# [L] Pre-build package manifests let warm swole test reruns skip Cargo

## Goal

A warm no-op `swole test` rerun, and a fresh worktree of an unchanged commit, verify each requested package against a cached pre-build package manifest and replay its passing batches without running Cargo, in under 50 ms, whenever the cached manifest covers the requested build options, lints, targets and tests. `swole test`'s batch cache (keyed by the built binary's digest, stored locally and in `mbx-cache` through the shared client in `crates/cargo-swole/src/mbx.rs`) already replays passes once Cargo has built.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`, revising [kixel-ai/swole#48](https://github.com/kixel-ai/swole/pull/48)), carried over from the batch cache's quest:

- ✅ Store per-package pre-build verified baseline manifests in `mbx-cache` (keyed by package source closure, lockfile, toolchain/devShell/rustc identity, effective encoded `RUSTFLAGS`, linker selection, profile, resolved feature set, clippy/warning lint policy, requested target/test set, target triple, effective CPU caps, timeout policy, and allowlisted env) alongside `binary_hash` batch manifests, so fresh worktrees inherit warm baselines for unchanged crates and warm no-op reruns skip Cargo in <50 ms whenever the cached manifest covers the requested build options, lints, targets, and tests (rejected: `binary_hash`-only manifests).
- Key: `blake3("swole-test-pkg-v1" || package_source_closure || lockfile || toolchain_id || normalized_effective_rustflags || linker || profile || resolved_features || lint_policy || requested_targets_and_tests || target || cpu_caps || timeout_policy || preload_hash || allowlisted_env)`, where workspace remap flags (`--remap-path-prefix=<workspace>=<dest>`) have their local workspace source path normalized (for example to `$WORKSPACE=<dest>`) before hashing while preserving the destination and exact flag order. Never let `--no-clippy --allow-warnings` or a different feature set satisfy a stricter plain `swole test`.
- On a cold run, upload the package manifests beside the batch manifests the batch cache already publishes; on lookup, a package whose manifest covers the request replays the batch passes it lists through the batch cache's input checks, and any other package builds.
- Prove it with the batch cache's mock `mbx-cache` (`crates/cargo-swole/tests/common/mbx.rs`): a second run from another worktree path replays without Cargo, and a `--no-clippy --allow-warnings` pass or another feature selection never satisfies a plain `swole test`.

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - shares the `mbx-cache` v1 HTTP client
