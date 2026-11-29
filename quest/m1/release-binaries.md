# [S] Attach prebuilt cargo-swole binaries to each release

## Goal

Each `cargo-swole` release on crates.io gets attested prebuilt binaries, which crabx and cargo-binstall install, for the hosts swole measures on (x86_64 Linux for every mode; Linux and macOS for `bench`), each archive carrying the license notices of swole and every dependency compiled into it. `release.yml` builds them on every target before it publishes to crates.io, so a version whose binaries fail to build is never published.

## Plan

Call crabx's release pipeline from `release.yml` the way crabx's own `release.yml` does: a `check` job runs `crabx-dry-run.yml`, `crate` needs it, and a `binaries` job runs `crabx.yml` after `crate`, pinned to the same pipeline release.

As of `pipeline-v1.0.1`, the pipeline can't do this for swole:

- It builds every binary crate on every target and holds back a crate's whole release when one target fails. `cargo-swole` doesn't compile on Windows (its library uses `std::os::unix` throughout), and on aarch64 or musl Linux it embeds an empty preload, so `sim` and `quick` fail there.
- Its archives hold only the executables, without the MIT and Apache-2.0 notices that redistributing swole and its statically linked dependencies requires.

Don't stub Windows out to satisfy the pipeline: that would ship an attested archive that only prints an error.

Recommendation, once crabx skips targets a crate rules out: give `cargo-swole` a `compile_error!` on targets it cannot build, such as `cfg(not(unix))` for Windows, naming what it needs. Linux targets where only `bench` runs, such as aarch64 or musl, still build and ship, and their `sim` and `quick` keep failing loudly at run time, as they do today.

## Waiting

- kixel-ai/crabx: a tagged pipeline release whose archives bundle license notices, which skips a target a crate rules out with its own target-gated `compile_error!` (planned in crabx 2026-11-29, rather than a per-crate target list in the caller's config), and which holds `crabx-dry-run.yml` (first planned for `pipeline-v1.1.0`); check with `git ls-remote --tags https://github.com/kixel-ai/crabx 'pipeline-v*'` and that release's `pipeline/README.md`.
