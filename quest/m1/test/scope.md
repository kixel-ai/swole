# [M] Automatic scope for plain swole test

## Goal

Plain `swole test` runs only the tests of packages affected since the automatically resolved Git base, with the same base resolution, status line, same-name `@{upstream}` rejection, and `--all` full-workspace escape as [diff-scoped selection](/quest/m0/diff-selection.md), and verifies the unaffected packages against verified baselines instead of trusting the diff alone.

## Plan

Moved from the core runner quest, which landed `swole test` itself in [kixel-ai/swole#56](https://github.com/kixel-ai/swole/pull/56).

✅ Plain `swole test` uses the automatic base resolution (including rejecting a same-name `@{upstream}`), status line, and explicit full-workspace escape in [the shared selection plan](/quest/m0/diff-selection.md). A Git diff identifies affected packages. Within scope, reuse hermetic passes automatically (rejected: requiring `--changed` or a since-last-run flag). Test cold, warm, and fixture-only changes with the same command.

Decided 2026-11-28 (maintainer, `/quest-plan`, revising [kixel-ai/swole#48](https://github.com/kixel-ai/swole/pull/48)):

- ✅ Verify unaffected packages against per-package pre-build verified baseline manifests in `mbx-cache` (keyed by package source closure, lockfile, toolchain/devShell, normalized effective encoded `RUSTFLAGS`, linker, profile, resolved features, clippy/warning lint policy, requested targets/tests, target triple, CPU caps, timeout policy, and allowlisted env) rather than falling back to a full-workspace build whenever a fresh worktree lacks local `binary_hash` results. Run a pre-Cargo check against verified manifests so warm no-op reruns skip Cargo in <50 ms only when the cached manifest covers the requested build options, lints, targets, and tests. On a genuinely unverified baseline, include uncovered work (rejected: trusting the diff without a baseline; keeping `binary_hash`-only manifests with cold-baseline full rebuilds).
- ✅ Do not add `swole check` or `swole build`: `mbx` already wraps `cargo build` for compile caching, and `cargo check`'s `--emit=metadata` misses `swole test`'s `--emit=metadata,link` cache keys (rejected: adding `swole check` and/or `swole build`; replacing `mbx` with `swole`).

Recommendations for the implementer:

- Reuse diff-selection's affected-package computation (the snapshot diff, reverse dependencies, and full-workspace fallbacks), selecting each affected package's test targets with `-p` in the `cargo test` that `crates/cargo-swole/src/test.rs` builds.
- An explicit `-p`, `--workspace`, or target selection after `--` is the caller's scope and skips automatic selection, as explicit benchmark lists do.

## Required

- [Diff-scoped benchmark selection](/quest/m0/diff-selection.md) - the shared base resolution and affected-package computation
- [Cross-host test-result caching](/quest/m1/test/mbx-cache.md) - the verified per-package baseline manifests unaffected packages are checked against
