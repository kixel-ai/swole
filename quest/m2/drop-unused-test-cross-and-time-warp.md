# [S] Drop unused --cross and --time-warp modes from swole test and swole check

## Goal

Remove `--cross` from `swole test` and `swole check`, and remove `--time-warp` from `swole test`, cutting a whole container execution backend and cross-platform synchronization interposition layer before public announcement.

Non-goals: removing `swole test` or `swole check` (kept active after `kixel-ai/rust2` archived and used by `moq-dev/kodecs`); removing `--real-time` or `--shuffle` (the remaining deterministic vs real-time clock toggle and test-order shuffling stay); changing `sim` or `bench` behavior.

## Plan

Decided 2026-12-26 (structural simplification audit, W8-P6): ✅ drop both `--cross` and `--time-warp` from `swole test` / `swole check` (rejected: keeping `--cross`, which already bypasses caching, Landlock sandboxing, and virtual-clock preloading while carrying Docker `/target`/`/project` mount remapping and a custom `\u{1}` exit-code sentinel with zero callers across `moq-dev` and `kixel-ai`; keeping `--time-warp`, which injects synchronization interposition across Linux and macOS preloads with zero callers across `moq-dev` and `kixel-ai`).

Implementation guidance:

- **Remove `--cross` from `swole test` and `swole check`:**
  - Delete `--cross` parsing, validation, and usage text in `crates/cargo-swole/src/check.rs` (`BuildOptions::cross`, `--cross` target guard, `cross` command dispatch, and cache/remap bypass branches) and `crates/cargo-swole/src/test.rs` (`cross()`, `cross_artifact_on_host()`, `CROSS_CONTAINER_OPTS --init` injection, `refuses_only_a_runner_cross_cannot_chain`, and cross-specific `Launch` variants/tests).
  - Remove `EXITED` sentinel parsing from `crates/cargo-swole/src/test/libtest.rs` (needed only because `cross` exits 101 for crashes too).
  - Cross-target test runs invoke `cross test` directly.
- **Remove `--time-warp` from `swole test`:**
  - Delete `--time-warp` parsing, `--real-time` conflict check, cache bypass, and usage text in `crates/cargo-swole/src/test.rs`, plus `SWOLE_TEST_WARP` forwarding through `crates/cargo-swole/src/test/sandbox.rs` and `crates/cargo-swole/src/test/preload.rs`.
  - Delete `WARP` / `PERTURB_STEP` / `perturb()` and `SWOLE_TEST_WARP` startup parsing in `crates/cargo-swole/pinned.rs`.
  - Remove warp-only synchronization interposition hooks from Linux `crates/cargo-swole/preload.rs` (`pthread_mutex_lock`, `poll`, `epoll_wait`, `SYS_FUTEX` perturbation) and macOS `crates/cargo-swole/test_interpose.rs` (`kevent`, `dispatch_semaphore_wait` perturbation), keeping only the default deterministic virtual clock (`strict`) and `--real-time`.
  - Remove `--cross` and `--time-warp` documentation from `docs/reference.md` and warp/cross-specific tests in `crates/cargo-swole/tests/integration/test.rs`.
- **Verification:**
  - Confirm `just ci` passes with all remaining `swole test` (strict virtual clock, `--real-time`, `--shuffle`, Landlock sandbox, and cache) and `swole check` tests green.

## Related

- [split-preload-sources-and-simplify-build](/quest/m2/split-preload-sources-and-simplify-build.md)
