# [S] Replace remaining context prose with mechanical CI and dev-shell guards

## Goal

Convert recurring agent mistakes found in the 2026-12-31 `AGENTS.md` and cross-host transcript audit into mechanical fail-fast guards—conventional-commit merge-queue enforcement, dev-shell/toolchain validation, cross-arch Linux metadata/preload lints, and `SKILL.md` schema-version sync tests—and delete the temporary conventional-commit prose from `AGENTS.md` once the queue guard is live.

Non-goals: duplicating macOS/AArch64 native `check.yml` preload jobs, JSON schema contract snapshots, or Windows CI coverage already owned by [ci-preload-lints-schema-contracts-and-test-gates](/quest/m2/ci-preload-lints-schema-contracts-and-test-gates.md), or adding C cross-compilers / cross-linkers for `swolesim` (`blake3`'s `c/blake3_neon.c`) or `cargo-swole`'s host-specific cdylib builds.

## Plan

1. **Conventional-commit merge-queue guard (`.github/workflows/queue-build.yml`, `justfile`, `AGENTS.md`):**
   - Check every commit subject in `origin/main..HEAD` during `queue-build.yml` on `refs/heads/quest-queue/main/candidate` (via a `just` helper or dedicated step with a unit/shell check), rejecting any subject that does not match `^(feat|fix|chore|docs|refactor|test|ci|perf|build|style)(\([^)]+\))?!?: ` (while allowing `release-plz` `chore: release ...` commits, which already match) and printing an actionable fix naming `!` for breaking changes.
   - Delete the conventional-commit PR-title bullet from `AGENTS.md` in the same PR once the queue guard enforces it mechanically (upstream early-catch tracked in [kixel-ai/quest#3031](https://github.com/kixel-ai/quest/issues/3031)).
2. **Fail-fast dev-shell and toolchain guard (`justfile`, `flake.nix`):**
   - Add a fast `_lint-env` prerequisite to `just _lint` / `just ci` that verifies `rustc --version` matches `rust-toolchain.toml`'s channel and (on `x86_64-linux`) `SWOLE_TEST_STATIC_LIBC` is set, exiting immediately with `run: nix develop --command quest gate just ci` when invoked outside the dev shell.
   - Ensure `flake.nix`'s default devShell places the Nix Rust toolchain ahead of any host `~/.rustup` shims on `PATH` so `nix develop --command quest gate just ci` never needs manual `PATH` overrides.
3. **Cross-arch compile and preload metadata lints on Linux (`rust-toolchain.toml`, `justfile`):**
   - Add `aarch64-unknown-linux-gnu` and `aarch64-apple-darwin` to `rust-toolchain.toml`'s `targets` (beside `x86_64-pc-windows-msvc`).
   - Extend `_lint-preloads` to cross-lint `#![no_std]` preloads via `clippy-driver --emit=metadata` for `aarch64-unknown-linux-gnu` (`preload_bench.rs`, `preload_test.rs`) and `aarch64-apple-darwin` (`interpose.rs`, `test_interpose.rs`), and add parallel `cargo clippy --locked -p swole -p swole-macros --all-targets --target <triple> -- -D warnings` checks for both targets (pure Rust crates with no C build scripts or cross-linker needed; leave `swolesim`—whose Unix `blake3` dependency compiles `c/blake3_neon.c` on aarch64—and `cargo-swole` to native `aarch64-linux` and `macos` jobs in `check.yml`).
4. **Docs-code schema-version drift guard (`crates/cargo-swole`):**
   - Add a unit test asserting `SKILL` (`crates/cargo-swole/SKILL.md`, kept byte-identical with `skills/swole/SKILL.md` by `_lint-copies`) states the live `metrics::SCHEMA_VERSION` and `metrics::BENCH_SCHEMA_VERSION` constants so schema bumps cannot silently leave the shipped agent skill stale.

## Related

- [ci-preload-lints-schema-contracts-and-test-gates](/quest/m2/ci-preload-lints-schema-contracts-and-test-gates.md) - tightens `_lint-preloads` flags and runs native macOS/AArch64 preload lints in `check.yml`
- [kixel-ai/quest#3031](https://github.com/kixel-ai/quest/issues/3031) - upstream early conventional-commit PR title check in `quest start` / `quest pr land`

## Hosts

- linux
- x86_64
- nix
