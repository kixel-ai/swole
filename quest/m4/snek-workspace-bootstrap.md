# [S] Bootstrap snek workspace, proof gates, and mir2rs materialization

## Goal

Add `snek` toolchain integration (`snek.toml`, `.gitattributes`, `flake.nix` including `devShells.ci`, `.github/workflows/check.yml`, `rattle/`, and `justfile` / CI gates) to `kixel-ai/swole` with a minimal proven starter crate (`rattle/swole_core`) materialized via `snek rs emit` / `snek rs materialize`, so every subsequent `m4` quest can add proven Rattle crates and land independently with full proof checks across x86-64 Linux, ARM64 Linux, and ARM64 macOS.

Non-goals: migrating any production `swole`, `swolesim`, or `cargo-swole` logic yet (handled in Wave 2 quests); changing `release-plz` or `crates.io` release workflows yet (handled in [rattle-native-cli-macos-windows-and-release](/quest/m4/rattle-native-cli-macos-windows-and-release.md)); editing `VISION.md` or `AGENTS.md`.

## Plan

1. **Root manifest & Git attributes:**
   - Add root `snek.toml` (`repository = "kixel-ai/swole"`, `mir-url = "https://mir.moq.dev"`), pinned to the current `kixel-ai/snek` release matching `flake.lock`, and add `rattle/** -text` to `.gitattributes` so MIR source hashing is line-ending stable across hosts.
   - Ignore `.tmp/` (if not already ignored) and commit no raw `.rpkg.zst` blobs in Git (only `mir/rpkg.sha256`, `mir/sources.sha256`, and `mir/cases.txt` with `miri` markers).
2. **Nix, `justfile`, and cross-host CI integration:**
   - Add `snek` input to `flake.nix` and include `snek` in both the default dev shell and `devShells.ci` (plus LLVM 23 tools where `snek tv` / hosted builds run) without regressing `packages.default` (`cargo-swole`) closure checks (`disallowedReferences`).
   - Add `just prove` (`snek toolchain && snek prove --check`), `just fetch` (`snek fetch`), and `just tv` recipes, wire `snek prove --check` and `snek fetch` + `snek rs emit` freshness checks into `just ci`, and add `just prove` to the ARM64 Linux and ARM64 macOS jobs in `.github/workflows/check.yml` so every proving host runs proof verification in CI.
3. **Starter crate & mechanical proof-bar checks:**
   - Create `rattle/swole_core` (a tiny `#![never_panics]` `#![total]` crate with `specs/Allows.antt`, `mir/cases.txt` with `miri` markers, and `[rs]` export) and prove it via `snek prove --write --upload swole_core`.
   - Add a mechanical check in `just _lint` enforcing the two-tier `m4` bar across `rattle/*`: `#![never_panics]`, `#![total]` (or explicit `#[partial]` allowlist), `specs/Allows.antt` present, `mir/cases.txt` has at least one `miri` line per exported function, and zero stale MIR.
4. **Verify & pin pre-`m4` performance baseline:**
   - Record the pre-`m4` `main` Rust baseline commit SHA (and 3-run median default-`--jobs` `swole sim` wall-clock numbers on `moq-dev/moq` and `kixel-ai/rind`) in [quest/m4/README.md](/quest/m4/README.md) so all subsequent simulator, translator, and runtime cutovers share one non-compounding ≤ 5% cumulative speed budget. If any `m3` performance quest lands after bootstrap, re-pin that baseline in [quest/m4/README.md](/quest/m4/README.md) before the next Wave 2/3 cutover, and compare each cutover against both its immediate pre-cutover Rust parent and the pinned cumulative baseline so later `m3` speedups can never mask a Rattle regression.
   - Run `nix develop --command quest gate just ci` on x86-64 Linux and `just prove` on ARM64 Linux and ARM64 macOS (confirming `snek prove --check`, `snek rs verify-package` smoke check, and all existing Rust tests pass unchanged).

## Hosts

- linux
- x86_64 - initial `snek prove --write --upload` and `just ci` validation
- aarch64 - verify `snek prove --check` and `check.yml` job on ARM64 Linux
- macos - verify `snek prove --check` and `check.yml` job on ARM64 macOS
- nix - `flake.nix` (`shell` and `devShells.ci`) `snek` input wiring

## Required

- [ci-native-scope-and-site-lint-fast-path](/quest/m3/ci-native-scope-and-site-lint-fast-path.md) - edits `check.yml`, `flake.nix`, and `justfile` first
