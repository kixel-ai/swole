# [XS] Turn on required trusted publishing after swole's first workflow release

## Goal

Later versions of `swole-macros`, `swole`, and `cargo-swole` publish only from `kixel-ai/swole`'s `release.yml` through trusted publishing, with crates.io refusing any other token.

## Plan

Done: `0.1.0` of all three crates was published by hand on 2026-11-30 from `main` at `64b5e5c2` (crates.io creates a crate only from a person's token). Each has a trusted publisher for `kixel-ai/swole`, workflow `release.yml`, and environment `crates-io`. A dispatched `Release` run on `main` [published nothing](https://github.com/kixel-ai/swole/actions/runs/46485888302), as planned at `0.1.0`. `release.yml` now also runs on each push to `main`, so the next version bump that lands publishes without anyone dispatching it, which CONTRIBUTING's Releasing section describes. The READMEs install `cargo-swole` and depend on `swole` from the registry, and a runner installed from crates.io ran the harness README's example against the registry's `swole 0.1.0`.

What remains is the first release the workflow itself publishes: confirm that its `crate` job published all three crates, then turn on "Require trusted publishing" for each.

## Waiting

- Maintainer (action): after the first version bump lands and `release.yml` publishes it (check that the run's `crate` job succeeded and the version is on https://crates.io/crates/swole, https://crates.io/crates/swole-macros, and https://crates.io/crates/cargo-swole), turn on "Require trusted publishing" in each crate's crates.io settings (needs the crate owner's crates.io session; crates.io has no API for it).
