# [XS] Publish swolesim's initial crates.io release

## Goal

`swolesim` exists on crates.io with Trusted Publishing (`kixel-ai/swole`, `release.yml`, environment `crates-io`) configured and required, so `release-plz` publishes `swolesim` alongside `swole`, `swole-macros`, and `cargo-swole` with its exact companion pin resolving from crates.io.

Non-goals: changing `swolesim`'s crate boundary or workspace extraction (owned by extract-swolesim-crate), or gating the `v0.4.0` announcement in [announce-swole](/quest/m2/announce-swole.md).

## Plan

Per [CONTRIBUTING.md](/CONTRIBUTING.md), crates.io Trusted Publishing cannot create a brand-new crate, so `swolesim`'s initial version must be published by hand before `release-plz` (`.release-plz.toml`, `.github/workflows/release.yml`) can publish it via OIDC (matching historical `quest/m0/first-publish.md`).

1. **Wait for cleanup and guard release ordering:** Wait for [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) and [Fix bench clock-overhead probe and verdict edge cases](/quest/m2/bench-verdict-and-clock-probe-fixes.md) to merge to `main` (extract-swolesim-crate already landed in [#522](https://github.com/kixel-ai/swole/pull/522)). Do not merge any open `release-plz` release PR (such as `#518` `chore: release v0.5.0`) that bumps `swolesim` until those cleanups land and `swolesim` has been manually published and configured for Trusted Publishing, or `release-plz` will fail mid-release.
2. **Dry-run from merged `main`:** From the merged `main` commit, run `cargo publish --dry-run -p swolesim` and verify the package name, workspace version match, repository and license metadata, included files, and the exact `=<version>` companion pin in `crates/cargo-swole/Cargo.toml`.
3. **Publish initial version and add Trusted Publisher:** Publish the initial `swolesim` version by hand using a personal crates.io token (`cargo publish -p swolesim`), then configure crates.io Trusted Publishing for `swolesim` with repository `kixel-ai/swole`, workflow `release.yml`, and environment `crates-io`.
4. **Verify registry resolution and OIDC release:** Confirm `swolesim` and its initial version appear on `https://crates.io/crates/swolesim`. After the next `release-plz` release runs and publishes/tags all four crates (`swole-macros`, `swole`, `swolesim`, and `cargo-swole`), confirm `cargo-swole`'s exact `swolesim` pin resolves from crates.io in a clean build (for example `cargo install --locked cargo-swole`).
5. **Require Trusted Publishing:** Once OIDC publishing succeeds for `swolesim`, enable "Require trusted publishing" in `swolesim`'s crates.io settings (requires the crate owner's crates.io session; crates.io has no API for it).

## Required

- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - clean up `swolesim`'s hidden surface, `Cargo.toml`, and `release.yml` `tag_gate` before its initial publish
- [Fix bench clock-overhead probe and verdict edge cases](/quest/m2/bench-verdict-and-clock-probe-fixes.md) - land pre-`v0.5.0` `bench` verdict/clock fixes before merging `#518`

## Waiting

- Maintainer (action): after extract-swolesim-crate merges to `main` and before merging any `release-plz` PR that bumps `swolesim`, run `cargo publish --dry-run -p swolesim`, publish the initial `swolesim` version by hand with a personal crates.io token, configure Trusted Publishing (`kixel-ai/swole`, `release.yml`, environment `crates-io`), confirm the next `release-plz` release publishes and tags all four crates with `cargo-swole`'s exact pin resolving from crates.io in a clean build, and enable "Require trusted publishing" in `swolesim`'s crates.io settings (verify on `https://crates.io/crates/swolesim` and the `Release` workflow run).

## Closes

- [#523](https://github.com/kixel-ai/swole/issues/523)
