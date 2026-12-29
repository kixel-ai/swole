# [M] Deduplicate integration test target dirs and cap inner test parallelism

## Goal

`cargo-swole`'s integration test suite reuses shared target directories for identical `swole` fixture builds instead of compiling `swole`/`swole-macros`/`syn`/`quote`/`proc-macro2` in release mode ~25+ separate times, stops leaking 12 persistent target directories into `target/tmp/`, and caps inner `swole test --jobs` in `tests/integration/test.rs` to eliminate `N × N` CPU/RAM oversubscription during `just test` and CI.

Non-goals: weakening test coverage or skipping SwoleSim repeatability checks; changing production `swole` behavior; or changing `/dev/shm/swole-bench.lock` behavior (tracked in [Unblock swole-bench lock serialization](/quest/m2/bench-lock-and-test-isolation.md)).

## Plan

Verified wastes from live CI logs (`Queue` run `52420813044`, macOS `Check` run `52162432861`) and test audit:

- `tests/integration/bench.rs` (6 tests), `tests/integration/run.rs` (15+ tests), and `tests/integration/inspect.rs` create isolated `CARGO_TARGET_DIR`s (`dir.join("target")` or per-test `common::tmpdir().join("*-target")`), recompiling `swole` + `swole-macros` + `syn` + `quote` + `proc-macro2` + `inventory` in release mode (`-Cdebuginfo=limited -Cstrip=none`) from scratch for each test—and again for `<base>` in each test's compare cache. On macOS CI (3 cores), 28 integration tests took **186.22s**.
- 12 persistent directories under `common::tmpdir()` (`harness-target`, `hardware-measured-target`, `filter-targets-build`, `filter-features-build`, `sim-mismatched-names-target`, `compare-functions-target`, `compare-select-target`, `empty-targets-target`, `target-runners-target`, `sim-hides-target`, `env-target`, `list-target`) are never wrapped in `Scratch` and accumulate inside `target/tmp/`, bloating every agent worktree and getting archived in `.github/workflows/check.yml`'s `target` cache.
- `tests/integration/test.rs` (`isolated()`) runs 117 tests with `MBX_SCHED_DISABLE=1` and no `--jobs` cap, so each parallel `cargo test` thread spawns up to `available_parallelism()` `swole test` worker threads (`N × N` oversubscription).

Implementation plan:

1. **Avoid the `#174` artifact-collision race while sharing dependency builds:** Commits `e91b649434` and `5685d830a4` (`Closes #174`) gave fixtures separate target directories because multiple tests in `run.rs` write different `a/benches/x.rs` files into the same package/target name (`a`/`x`), and Cargo's target lock only guards the build step (not the subsequent list/measure step) while still serializing every build that shares a target directory; `executable()` in `run.rs` also asserts a single `x-*` binary in `target/release/deps`. To reuse compiled dependency crates (`syn`, `quote`, `proc-macro2`, `inventory`, `swole-macros`, `swole`) safely without reintroducing `#174`:
   - Give each fixture that opts into a shared `CARGO_TARGET_DIR` a unique package name (and unique bench target name where needed, matching its scratch name) so concurrent tests never overwrite each other's bench executable between build and run, and update `executable()` callers to match the fixture's unique target name.
   - Keep separate per-test `Scratch` target directories for tests that intentionally mutate rustflags, test target-dir path independence, test clean-build behavior, or require identical package/target names across checkouts—ensuring those directories live inside `Scratch` so they are removed on pass.
2. **Eliminate persistent `target/tmp` sprawl & trim CI cache:** Replace the 11 redundant single-test persistent directories under `common::tmpdir()` (`hardware-measured-target`, `filter-targets-build`, `filter-features-build`, `sim-mismatched-names-target`, `compare-functions-target`, `compare-select-target`, `empty-targets-target`, `target-runners-target`, `sim-hides-target`, `env-target`, `list-target`) with either the uniquely-named shared fixture target or `Scratch`-owned per-test dirs (keeping `harness-target` for the workspace's own `crates/swole/benches/*` targets), and ensure `.github/workflows/check.yml`'s `target` cache does not archive per-test scratch directories.
3. **Cap inner `swole test --jobs` in `tests/integration/test.rs`:** Pass `--jobs 2` (or `1`) by default in `isolated()` / `swole()` unless a test explicitly supplies `--jobs` to exercise concurrency, preventing `N × N` thread explosions when multiple agents or CI slots run `just test` concurrently.
4. **Verify:** Measure before/after `just test` wall time, peak RSS/process count, and `target/tmp` disk footprint on Linux (and confirm all tests pass under `just ci`).

## Related

- [Unblock swole-bench lock serialization](/quest/m2/bench-lock-and-test-isolation.md) - removes the remaining Linux integration test wall-clock bottleneck
- [Parallelize lint, slim macOS CI Nix setup, and gate binaries workflow](/quest/m2/ci-and-workflow-speedup.md) - complementary build-profile and CI speedup
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked
