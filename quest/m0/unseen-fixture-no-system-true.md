# [XS] Run the untraced-child reuse fixture without a system true

## Goal

The untraced-child reuse test fixture (`unseen` in `crates/cargo-swole/tests/run.rs`) invokes an absolute executable path embedded by the test driver before clearing the child environment, so it passes under Valgrind on Nix-only filesystems lacking `/bin/true` and `/usr/bin/true` while still asserting that untraced children are not reused.

Non-goal: changing result-reuse policy or restoring `PATH` or `LD_PRELOAD` in the cleared child environment.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#143](https://github.com/kixel-ai/swole/issues/143)):

- ✅ Resolve an absolute executable path before `env_clear()` in the untraced-child fixture so it works without `/bin/true` or `/usr/bin/true` while keeping the child untraced (rejected: relying on system `/bin/true` or `/usr/bin/true`; restoring `PATH` in the cleared child).

Culprit: [kixel-ai/swole#65](https://github.com/kixel-ai/swole/pull/65) (introduced `cleared()` in `crates/cargo-swole/tests/run.rs`, which calls `Command::new("true").env_clear()`, failing with `ENOENT` on Nix-only mount namespaces such as the Quest land watcher).

- Resolve the absolute path to `true` (or a fixture-owned helper executable) in the test driver (`crates/cargo-swole/tests/run.rs`) when generating the fixture source, and embed it as a string literal in `cleared()` (and in `child()` / `without-window` if they also depend on `true`). Do not run a `PATH` lookup inside the Valgrind-traced fixture itself, which would record host-specific `PATH` directory stats as traced inputs.
- Keep `.env_clear()` on the child `Command` so `LD_PRELOAD` is absent and the child remains untraced.
- Verify under Valgrind with `/bin/true` and `/usr/bin/true` absent (or in a mount namespace mirroring the Quest land watcher) that the child exits successfully and the `unseen` benchmark result is still not reused.

## Hosts

- linux - exercises Valgrind `sim` result-reuse tests

## Closes

- [#143](https://github.com/kixel-ai/swole/issues/143)
