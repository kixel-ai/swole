# [S] Fix native-scope cache verification, isolate _lint-arm, and add a site CI fast path

## Goal

Close the remaining CI scoping, caching, and dev-shell efficiency gaps from [#631](https://github.com/kixel-ai/swole/pull/631), [#633](https://github.com/kixel-ai/swole/pull/633), [#634](https://github.com/kixel-ai/swole/pull/634), and [#621](https://github.com/kixel-ai/swole/pull/621): prevent stale cached `.d` files from breaking `native-scope.sh verify`, verify Apple preload dep-info roots on macOS, expand fail-closed `unaffected` paths, isolate `_lint-arm` from shared cross-build targets, eliminate nested `nix shell` overhead in `just _lint-site` with a dedicated `site/**` fast path, and tighten `toolchain_cargo()` in `cargo.rs` unit tests.

Non-goals: refreshing `site/evidence/` or editing landing-page HTML/JS (owned by [polish-site-and-refresh-evidence](/quest/m2/polish-site-and-refresh-evidence.md)); modifying frozen production target-directory resolution in `cargo.rs`; relaxing any fail-closed CI proof.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after post-`#623` PR audit):

- ✅ Plan one `[S]` cross-platform CI/dev-shell hygiene quest (`linux`, `macos`, `windows`), requiring [ci-lock-etxtbsy-and-scratch-test-fixes](/quest/m3/ci-lock-etxtbsy-and-scratch-test-fixes.md) (`[XS]`, edits `justfile`) so both `justfile` edits serialize cleanly and `site/**` fast-pathing runs `_lint-site`, `_lint-tombi`, and `_lint-quest` without skipping site checks (rejected: keeping `site/**` on full Rust + macOS/Windows/ARM64 CI; skipping `_lint-site` or `_lint-tombi` in `docs_only`; keeping nested `nix shell nixpkgs#python3` on every `just ci`).

Implementation steps:

1. **Harden `.github/native-scope.sh` and `.github/workflows/check.yml`:**
   - Prevent stale restored `target/debug/deps/*.d` files from causing false failures in `.github/native-scope.sh verify` (`.github/workflows/check.yml:89-99, 108, 121`) when a file moves into `unaffected` without changing `Cargo.toml`/`Cargo.lock` (e.g., prune stale `.d` files before compiling or emit fresh dep-info for the verified build).
   - On `Darwin`, assert `crates/cargo-swole/interpose.rs` and `crates/cargo-swole/test_interpose.rs` appear in `$compiled` inside `native-scope.sh verify` (`native-scope.sh:64-65`) so Apple preload dep-info coverage can never silently vanish.
   - Move `#[cfg(swole_sim)]` onto `mod inspect;` in `crates/cargo-swole/tests/integration/main.rs:9-12` (removing inner `#![cfg(swole_sim)]` from `inspect.rs:4`), and add only genuinely `cfg`-gated / non-compiled files to `unaffected`: `crates/cargo-swole/tests/integration/inspect.rs`, `crates/cargo-swole/src/inspect/disasm/{arm,x86,table}.rs`, `crates/cargo-swole/src/inspect/disasm/{arm,x86}/**`, `crates/cargo-swole/src/mapped_libc.rs`, `crates/cargo-swole/tests/integration/common/bench_lock.rs`, `crates/swolesim/src/test_support.rs`, and `site/**` (never adding `crates/cargo-swole/src/inspect/**`, since macOS and Windows compile `inspect.rs`, `json.rs`, `native.rs`, and `disasm/none.rs`), plus `site/**` to `.github/workflows/check.yml:12-19` `paths-ignore`. Prove the updated list with `native-scope.sh verify` on macOS and Windows.

2. **Eliminate nested `nix shell` in `just _lint-site` and add a `site/**` CI fast path (`flake.nix`, `justfile`):**
   - Add `pkgs.python3` to `flake.nix:91-99` `shell.packages` and update `justfile:242` (`site`) to run `python3 site/build.py` directly inside the dev shell instead of shelling out to `nix shell --inputs-from . nixpkgs#python3` on every `just check` / `just ci`.
   - Extend `justfile:164-185` (`ci`) so changes restricted to `docs` + `site/**` run `_lint-quest`, `_lint-site`, and `_lint-tombi` (covering `site/evidence/Cargo.toml` cleanly) instead of triggering full Rust `just ci-full`.

3. **Isolate `_lint-arm` and tighten `toolchain_cargo()` test helper (`justfile:75`, `crates/cargo-swole/src/cargo.rs`):**
   - Pass `--target-dir target/lint-arm` to `_lint-arm` in `justfile:75` so `CARGO_FEATURE_NO_NEON=1` cannot contaminate real local `target/aarch64-unknown-linux-gnu/` cross-builds (`blake3`'s `build.rs` does not emit `rerun-if-env-changed=CARGO_FEATURE_NO_NEON`).
   - Update `toolchain_cargo()` (`crates/cargo-swole/src/cargo.rs:2665-2670`, unit-test helper only) to fall back to `"cargo"` when `CARGO` is unset and also `env_remove("RUSTC_WORKSPACE_WRAPPER")`, and switch `cargo.rs:2840` (`resolves_the_target_directory_as_cargo_does`) to `toolchain_cargo()` without changing production `configured_target_dir()`.

4. **Verify:**
   - Pass `nix develop --command quest gate just ci` on Linux (including `docs_only`, `site`-only, and full code paths) and verify `native-scope.sh verify` passes cleanly on macOS and Windows.

## Hosts

- linux
- macos
- windows

## Required

- [ci-lock-etxtbsy-and-scratch-test-fixes](/quest/m3/ci-lock-etxtbsy-and-scratch-test-fixes.md) - edits `justfile` parallel recipes first

## Related

- [polish-site-and-refresh-evidence](/quest/m2/polish-site-and-refresh-evidence.md) - refreshes `site/evidence/` and visitor-facing landing-page HTML/JS
