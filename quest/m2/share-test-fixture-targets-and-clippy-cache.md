# [S] Share test fixture target dirs and eliminate cargo-test/just-ci clippy thrash

## Goal

Cut redundant Rust compilations and peak RAM across `just ci`, `cargo test`, and CI jobs (~15–22 CPU-hours/week saved across 596 `just ci` + 645 `cargo test` runs, cutting 37.0 GiB peak RAM and 25.8h local gate wait) by sharing dependency target directories across integration fixtures, removing the remaining unnecessary clippy runs in `swole test` fixtures, allowing targeted `just test -p <crate>` runs to reuse `just ci`'s `clippy-driver` artifacts, and bypassing the `mbx` Cargo shim for disposable unit-test scratch builds.

Non-goals: weakening or deleting any test assertion; switching `just test` onto `swole test` (rejected in `/quest/README.md` 2026-12-12); modifying production Cargo/compare resolver heuristics in `cargo.rs` or `compare.rs` (frozen 2026-12-27); adding `macho`/`pe` features to `crates/swolesim/Cargo.toml`; editing `AGENTS.md` or agent skills.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after dev-cycle CPU & CI telemetry audit):

- ✅ Fix redundant test-fixture recompilation, `cargo test` ↔ `just ci` `clippy-driver` artifact thrash, and `mbx` unit-test scratch misses in one `m2` `[S]` quest with zero coverage reduction (rejected: leaving per-test unshared `target/` dirs; putting `rustc-workspace-wrapper` in `.cargo/config.toml` where child test workspaces would inherit it; moving tests to nightly).

Implementation steps:

1. **Share dependency target directories across integration fixtures (`crates/cargo-swole/tests/integration/`):**
   - In `crates/cargo-swole/tests/integration/test.rs`:
     - Update `fixture()` and `isolated()` (`test.rs:164-219`) so ordinary fixtures give each scratch crate a unique package name (`fx-<scratch_name>` / sanitized `dir.name()`) and share a single `CARGO_TARGET_DIR` under `common::tmpdir().parent()/test-fixture-target` (instead of `.env_remove("CARGO_TARGET_DIR")` at line 217) with `CARGO_NET_OFFLINE=true`, so `tokio` (`test.rs:1015, 1500`), `io-uring` (`test.rs:1590`), `libc`, and their ~25 transitive crates compile **once per run** instead of from scratch inside each scratch directory.
     - Explicitly keep an isolated per-test `target` directory **and** the shared package name `fx` for cross-checkout cache replay tests such as `caches_passing_batches_across_checkouts_until_an_input_changes` (`test.rs:1794`, which builds two independent checkouts that must produce identical binaries to verify cache replay), as well as any test explicitly asserting target-directory layout, custom `CARGO_TARGET_DIR` behavior, or clean-target `Compiling` output.
     - Add `--no-clippy` to the few remaining non-linting `swole()` calls in `test.rs` (such as `test.rs:368`, `409`, and `714`, keeping `lints_before_testing` and `targets_build_and_lint_benches_and_examples_without_running_benches` linted; most `test.rs` calls already pass `--no-clippy`).
   - Migrate safe unshared `dir.join("target")` fixtures onto `common::fixture()`'s shared `fixture-target` (with unique package names per fixture so parallel tests never collide on compiled outputs): specifically `crates/cargo-swole/tests/integration/bench.rs:727, 942` (`pairs_a_base_commit_with_the_working_tree`), `inspect.rs:58` (where unique package names avoid collisions), and `run.rs:2698, 3412` (auditing package-name uniqueness before migrating) so `swole`, `swole-macros`, `syn`, `quote`, `proc-macro2`, and `inventory` compile once instead of per test.
   - Explicitly **keep** isolated per-test target directories on all call sites that depend on target-path variation, base-target separation, or same-package isolation: `run.rs:4207` and `run.rs:7025` (target-path independence tests), `run.rs:4327, 4332` and `inspect.rs:478` (base-target separation tests), and `run.rs:4649` (`selected_command`, which builds the same package/target names concurrently with other fixtures).

2. **Eliminate `cargo test` ↔ `just ci` `clippy-driver` double-compile thrash (`justfile`):**
   - Update `justfile`'s `test *args` recipe (`justfile:138-145`) so it passes `--workspace` only when `$@` does not already specify `-p` / `--package`, allowing `just test -p cargo-swole <filter>` and `just test -p swolesim <filter>` to run targeted tests with the exact same `lint_flags` (`clippy-driver` + `warnings="deny"`) as `just ci`.
   - Note on feature unification: `cargo-swole` already unifies `object`'s features (`elf, macho, pe, read_core, std`), so `just test -p cargo-swole` → `just ci` shares the exact Cargo unit hashes with zero workspace crate recompilations; `swolesim` requests a narrower `object` feature set (`elf, read_core, std`), so `-p swolesim` still avoids `rustc` ↔ `clippy-driver` thrash across repeated `-p swolesim` runs without widening `swolesim`'s published `Cargo.toml` features.
   - Keep `lint_flags` out of `.cargo/config.toml` (preserving `justfile:128`'s invariant that child test workspaces choose their own lint policy).

3. **Bypass the `mbx` Cargo shim for disposable unit-test scratch builds (`crates/cargo-swole/src/cargo.rs`):**
   - `cargo_swole` unit tests spawn `Command::new("cargo")` against PID-stamped temp dirs (`swole-scratch-<pid>-<n>` / `swole-fixture-<pid>-<n>`, `cargo.rs:162, 3275`). Those helpers already call `env_clear()` (`cargo.rs:894, 3324, 3786`), so `mbx` is reached via Quest's `cargo` shim on `PATH`, causing repeated `mbx[warning]: absolute path has no stable cache mapping` / `rustc search path kind is not cacheable yet: native` misses on every run.
   - Confirm how the shim is resolved in the Nix dev shell, then invoke the real toolchain `cargo` binary directly in those test-only helpers (e.g., via `env!("CARGO")` or resolving the toolchain sysroot `bin/cargo` ahead of Quest's shim on `PATH`) while keeping per-test fresh target dirs where assertions require a fresh `Running` line (`cargo_cfgs` at `cargo.rs:3320-3340`).

4. **Verify:**
   - Measure before/after on x86-64 Linux with `nix develop --command quest gate just ci`: record CPU-seconds, peak RSS (targeting a sharp drop from the 37.0 GiB baseline), and `tests/integration/main.rs` wall time in PR `## Validation`.
   - Confirm `just test -p cargo-swole <filter>` followed by `just ci` triggers zero workspace crate recompilations, and confirm `cargo_swole` unit tests emit zero `mbx[warning]` lines.

## Hosts

- linux
- x86_64

## Related

- [parallelize-bench-integration-and-trim-fixtures](/quest/m2/parallelize-bench-integration-and-trim-fixtures.md) - complementary integration-suite speedup for `bench::*` and `windows::*`
- [revert-swolesim-zygote](/quest/m2/revert-swolesim-zygote.md) - removes `zygote_fallback.rs` bench and zygote integration tests
- [simplify-x86-oracle-isolation-and-pmu](/quest/m3/simplify-x86-oracle-isolation-and-pmu.md) - cuts x86-64 oracle self-exec and mapping overhead in `swolesim`
