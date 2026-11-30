# [XS] Turn on release-plz publishing for swole's crates

## Goal

Later versions of `swole-macros`, `swole`, and `cargo-swole` publish only from `kixel-ai/swole`'s `release.yml`, which release-plz runs through crates.io trusted publishing, with crates.io refusing any other token.

## Plan

Done: `0.1.0` of all three crates was published by hand on 2026-11-30 from `main` at `64b5e5c2` (crates.io creates a crate only from a person's token). Each has a trusted publisher for `kixel-ai/swole`, workflow `release.yml`, and environment `crates-io`. The READMEs install `cargo-swole` and depend on `swole` from the registry, and a runner installed from crates.io ran the harness README's example against the registry's `swole 0.1.0`.

Decided 2026-11-30 (maintainer): `release.yml` runs release-plz, modeled on moq's `release-rs.yml` and rind's `release.yml`. A push to `main` opens or updates the release PR, which lands through the merge queue, and only that PR's commit publishes (`release_always = false`), which closes the race a version-check publisher has when a later push replaces a pending run (rejected: publishing whichever `main` commit carries an unpublished version).

What remains is what only the maintainer can do, then the first release the workflow publishes: confirm that the release job published all three crates and tagged them, then turn on "Require trusted publishing" for each.

## Waiting

- Maintainer (action): add the `kixel-ai-release` GitHub App's `APP_CLIENT_ID` and `APP_PRIVATE_KEY` as secrets of the `crates-io` environment of `kixel-ai/swole` (its secrets are empty today, and `release.yml` fails at its first step without them), and check that the App is installed on `kixel-ai/swole` with contents and pull-requests write. rind's `publish` environment holds the same pair. Until then each push to `main` that touches a crate fails the `Release` run.
- Maintainer (action): after release-plz's first release PR lands and the `Release` run publishes it (check that the run succeeded and the version is on https://crates.io/crates/swole, https://crates.io/crates/swole-macros, and https://crates.io/crates/cargo-swole), turn on "Require trusted publishing" in each crate's crates.io settings (needs the crate owner's crates.io session; crates.io has no API for it).
