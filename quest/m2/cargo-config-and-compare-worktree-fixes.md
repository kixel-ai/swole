# [S] Fix Cargo rustflags/runner config bugs and compare worktree integrity

## Goal

Fix concrete config-merge, runner-resolution, argument-parsing, and git worktree corruption bugs in `crates/cargo-swole/src/cargo.rs` and `crates/cargo-swole/src/compare.rs`, backed by Cargo-oracle and worktree-recovery tests.

Non-goals: adding new Cargo resolver or feature-unification heuristics (both remain frozen per [quest/README.md](/quest/README.md)) or splitting `cargo.rs`/`compare.rs`.

## Plan

1. **Fix `cargo::add_rustflags` config-file shadowing and string `cfg(all())` merge failure (`crates/cargo-swole/src/cargo.rs:535-575`):**
   - Stop setting `CARGO_ENCODED_RUSTFLAGS` solely from `CARGO_BUILD_RUSTFLAGS` when `.cargo/config.toml` also defines `[build] rustflags` (which Cargo merges rather than shadows), preserving config-file `build.rustflags` in `swole test` and `swole check`.
   - Handle string-valued `target.'cfg(all())'.rustflags` alongside string-valued `build.rustflags` so injecting `--config target.'cfg(all())'.rustflags=[...]` never fails Cargo with a string-vs-array config type mismatch.
2. **Fix `cargo::runner` missing probed flags and false `cfg` ambiguity (`crates/cargo-swole/src/cargo.rs:649-670`, `check.rs:110-128`):**
   - Pass the probed target's `flags` to `matching_runners` (matching `configured_runner` at `cargo.rs:2117`) so `target.'cfg(...)'.runner` enabled via `RUSTFLAGS` or config `rustflags` is honored instead of running the binary directly without its runner.
   - Deduplicate overridden same-key `cfg(...)` entries across config layers and allow exact-triple runners (`!exact.is_empty()`) to take precedence over multiple `cfg(...)` matches without falsely erroring.
   - Keep `path.parent().parent()` for included config files (matching Cargo's `Definition::root`, which resolves relative runner paths from two levels above the defining file) and pin that behavior with a Cargo-oracle test.
3. **Fix `--target-dir` precedence and `capture()` filename collisions (`crates/cargo-swole/src/cargo.rs:116-127, 2284-2299`):**
   - Make `arg_value` return the last occurrence (matching `manifest_path` and Cargo) when `--target-dir` is repeated.
   - Make `capture()` filenames unique across PID reuse (e.g. atomic counter alongside PID or retry on `AlreadyExists`).
4. **Fix `compare::rebase` outside-repo bypass and warm worktree recovery (`crates/cargo-swole/src/compare.rs:1036-1070, 1244-1325`):**
   - In `rebase()`, reject relative `--manifest-path` escaping the repo (e.g. `../../other/Cargo.toml`) and normalize `..` components after joining missing suffixes on absolute paths so `/repo/gone/../../outside/Cargo.toml` cannot escape the worktree.
   - In `checkout()`, remove stale `<common>/worktrees/<name>/index.lock` while holding the exclusive repo lock so an earlier `SIGKILL`/OOM never permanently bricks the warm worktree; clean untracked files outside `target/` between `base` and `head`; and pass `--force` to `submodule update --init --recursive`.
   - Handle `core.splitIndex = true` in `tree()` (`compare.rs:1043-1065`) so copying the index into a temporary `GIT_INDEX_FILE` does not fail on missing `sharedindex.<sha1>` or leave untracked shared-index files in the cache directory.
5. **Mechanical proofs & tests:**
   - Add Cargo-oracle tests in `cargo.rs` covering `CARGO_BUILD_RUSTFLAGS` + `.cargo/config.toml` `[build] rustflags`, string `target.'cfg(all())'.rustflags`, `RUSTFLAGS`-driven `cfg()` runner, overridden same-key `cfg()` runner, exact-triple + multi-`cfg` precedence, included-config relative runner root (`path.parent().parent()`), and repeated `--target-dir`.
   - Add tests in `compare/test.rs` covering relative and `..` `--manifest-path` escapes in `rebase()`, stale worktree `index.lock` recovery, untracked file cleanup across sides, and `core.splitIndex = true`.

## Hosts

- linux
- macos
- windows
