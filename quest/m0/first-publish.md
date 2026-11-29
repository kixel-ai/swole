# [XS] First publish of swole, swole-macros, and cargo-swole to crates.io

## Goal

`swole-macros`, `swole`, and `cargo-swole` `0.1.0` are on crates.io, and later versions publish from `kixel-ai/swole`'s `release.yml` through trusted publishing, with crabx's pipeline attaching attested `cargo-swole` binaries to each `cargo-swole-vX.Y.Z` release. Then any Rust workspace can add `swole` to `[dev-dependencies]` and install `cargo-swole` directly.

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2):

- ✅ Publish `swole-macros`, `swole`, and `cargo-swole` to crates.io under `MIT OR Apache-2.0` (rejected: git/Nix pin only with no crates.io publish; single combined crate).

The crates' metadata, `release.yml`, and the `crates-io` environment (deployable from `main` alone) are in place, and `cargo publish --dry-run --locked --workspace` passes. Until crates.io holds all three crates, each `Release` run fails its plan job, saying the first publish is manual.

Once the maintainer's steps below are done, check that the next `Release` run on `main` (or a dispatch) succeeds and that the crabx pipeline attached `cargo-swole` archives to `cargo-swole-v0.1.0`, then add a follow-up quest for the maintainer to try and announce swole.

## Waiting

- Maintainer (PC): publish `0.1.0` by hand once this quest's `release.yml` is on `main`: from a clean checkout of that `main` commit, run `cargo publish --locked --workspace`, which publishes `swole-macros`, `swole`, then `cargo-swole` (crates.io creates a crate only from a human's token, which no agent holds; crabx's pipeline refuses a version published from a dirty tree). Check https://crates.io/crates/swole, https://crates.io/crates/swole-macros, and https://crates.io/crates/cargo-swole.
- Maintainer (action): on crates.io, add a trusted publisher to `swole-macros`, `swole`, and `cargo-swole` naming repository `kixel-ai/swole`, workflow `release.yml`, and environment `crates-io`, then turn on "Require trusted publishing" for each after the first release the workflow publishes (needs the crate owner's crates.io session; crates.io has no API for it).
