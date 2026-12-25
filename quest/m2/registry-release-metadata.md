# [S] Fix GitHub, crates.io, and release metadata and slim published tarballs

## Goal

`kixel-ai/swole`'s GitHub repository metadata, GitHub Releases (`Latest` pointer and changelog body), crates.io manifests (`homepage`, `documentation`, keywords, categories, description), and published `.crate` tarballs are accurate, automated, and minimal: `cargo-swole`'s `.crate` excludes `tests/**` and `swole`'s `.crate` excludes `benches/**`.

Non-goals: modifying `kixel-ai/crabx`'s upstream pipeline (unnecessary once `release-plz` creates `cargo-swole`'s GitHub Release); adding an npm wrapper package; setting `rust-version` to `rust-toolchain.toml`'s moving channel (which would block consumers on older Rust 2024 toolchains) or adding a separate lower-MSRV CI job; creating a fourth workspace crate for test fixtures.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ automate `cargo-swole`'s GitHub Release (`Latest` + changelog notes) via `git_release_enable = true` on `cargo-swole` alone in `.release-plz.toml`, leave `rust-version` unset until a lower MSRV is tested in CI, exclude `tests/**` from `cargo-swole` and `benches/**` from `swole` via Cargo `exclude` (which strips both the files and `[[bench]]` entries from the published `.crate` without moving fixtures into a new crate), and gate [announce-swole](/quest/m2/announce-swole.md) on this quest (rejected: custom GitHub Release job replacing `release-plz`; pinning `rust-version` to `rust-toolchain.toml`'s moving `1.98.1` channel; creating a `crates/swole-fixtures` workspace member).

Implementation guidance:

- **GitHub Releases automation (`.release-plz.toml`):**
  - Keep `git_release_enable = false` under `[workspace]` so `swole` and `swole-macros` do not create duplicate releases, and set `git_release_enable = true` on `[[package]] name = "cargo-swole"`. Because `.github/workflows/release.yml` already grants `permission-contents: write`, `release-plz` creates `cargo-swole-v<ver>` with changelog notes and GitHub's `Latest` flag, and `crabx` (`binaries.yml`) finds the existing release, uploads the attested `.tgz` archives, and appends its `Skipped targets` block while preserving both the changelog body and `Latest`.
  - Update the live GitHub repository and current `cargo-swole-v0.3.1` release:
    - `gh repo edit kixel-ai/swole --description "Deterministic Rust benchmarks under SwoleSim (x86_64 simulator) and paired hardware timing, with line and assembly diffs" --homepage "https://docs.rs/swole" --add-topic rust,benchmark,benchmarking,performance,profiler,cargo,x86-64,deterministic,cli` (replacing the stale `"counted under stock Valgrind"` description).
    - `gh release edit cargo-swole-v0.3.1 -R kixel-ai/swole --latest` (replacing the stuck `cargo-swole-v0.1.3` `Latest` pointer) and prepend `crates/cargo-swole/CHANGELOG.md`'s `0.3.1` notes to its body while preserving the `<!-- crabx:skipped -->` block.
- **crates.io metadata (`Cargo.toml`, `crates/*/Cargo.toml`):**
  - Add `homepage = "https://github.com/kixel-ai/swole"` under `[workspace.package]`, inherit `homepage.workspace = true` in `swole`, `swole-macros`, and `cargo-swole`, and set `documentation = "https://docs.rs/swole"` on `swole` (and matching `docs.rs` URLs on `swole-macros` and `cargo-swole`).
  - Tighten `crates/cargo-swole/Cargo.toml`'s `description` (`"Deterministic Rust benchmarks under SwoleSim (x86_64 simulator), paired wall-clock timing, and assembly diffing"`), add `"profiling"` to `swole`'s `keywords` (5/5 slots), add `"proc-macro"` and `"profiling"` to `swole-macros`'s `keywords`, and add `"development-tools::testing"` alongside `"development-tools::profiling"` where applicable.
- **Slim `.crate` tarballs (`crates/cargo-swole/Cargo.toml`, `crates/swole/Cargo.toml`):**
  - Add `exclude = ["tests/**"]` to `crates/cargo-swole/Cargo.toml` (keeping `build.rs`, preload/interposer sources, `src/**`, and any embedded skill file).
  - Add `exclude = ["benches/**"]` to `crates/swole/Cargo.toml` so Cargo excludes the 5 internal test fixture benches and strips their `[[bench]]` entries from the generated published manifest while workspace tests keep all existing `crates/swole/benches/` paths unchanged.
  - Verify `cargo package --locked --no-verify --list` for all three publishable crates (`swole`, `swole-macros`, `cargo-swole`) confirms no `benches/` in `swole` and no `tests/` in `cargo-swole`, and verify `just ci` passes cleanly.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [rustdoc-and-black-box](/quest/m2/rustdoc-and-black-box.md) - pairs on crates.io / docs.rs polish
- [release-dry-run-gate](/quest/m2/release-dry-run-gate.md) - also touches release pipeline
