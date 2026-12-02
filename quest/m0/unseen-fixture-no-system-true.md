# [XS] Run the untraced-child reuse fixture without a system true

## Goal

The untraced-child reuse test fixture (`unseen` in `crates/cargo-swole/tests/run.rs`) invokes an absolute executable path resolved before clearing the child environment, so it passes under Valgrind on Nix-only filesystems lacking `/bin/true` and `/usr/bin/true` while still asserting that untraced children are not reused.

Non-goal: changing result-reuse policy or restoring `PATH` or `LD_PRELOAD` in the cleared child environment.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#143](https://github.com/kixel-ai/swole/issues/143)):

- ✅ Resolve an absolute executable path before `env_clear()` in the untraced-child fixture so it works without `/bin/true` or `/usr/bin/true` while keeping the child untraced (rejected: relying on system `/bin/true` or `/usr/bin/true`; restoring `PATH` in the cleared child).

Culprit: [kixel-ai/swole#65](https://github.com/kixel-ai/swole/pull/65) (introduced `cleared()` in `crates/cargo-swole/tests/run.rs`, which calls `Command::new("true").env_clear()`, failing with `ENOENT` on Nix-only mount namespaces such as the Quest land watcher).

- Resolve `true` (or a fixture-owned helper executable) to an absolute path while the dev shell's `PATH` is still available, and pass that absolute path to `Command::new(...).env_clear()`. Check `child()` and `without-window` in the same fixture if they also depend on `true`.
- Keep the child environment cleared so `LD_PRELOAD` is absent and the child remains untraced.
- Verify under Valgrind with `/bin/true` and `/usr/bin/true` absent (or in a mount namespace mirroring the Quest land watcher) that the child exits successfully and the `unseen` benchmark result is still not reused.

## Hosts

- linux - exercises Valgrind `sim` result-reuse tests

## Closes

- [#143](https://github.com/kixel-ai/swole/issues/143)
