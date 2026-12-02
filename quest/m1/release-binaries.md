# [S] Attach prebuilt cargo-swole binaries to each release

## Goal

Each `cargo-swole` release on crates.io gets attested prebuilt binaries, which crabx and cargo-binstall install, for the hosts swole measures on (x86_64 Linux with glibc for every mode, plus macOS and, once [the Windows build](/quest/m1/windows/build.md) lands, x86_64 Windows for `bench`), each archive carrying the license notices of swole and every dependency compiled into it. `release.yml` builds them on every target before it publishes to crates.io, so a version whose binaries fail to build is never published.

## Plan

Call crabx's release pipeline from `release.yml` the way crabx's own `release.yml` does: a `check` job runs `crabx-dry-run.yml`, the `release` job (release-plz) needs it, and a `binaries` job runs `crabx.yml` after `release`, pinned to the same pipeline release.

[Crabx `pipeline-v1.3.0`](https://github.com/kixel-ai/crabx/blob/pipeline-v1.3.0/pipeline/README.md) supports dry runs, archives with license notices, and target skips from a crate-owned `compile_error!`. Its dry run checks the calling commit. Its publishing workflow discovers crates.io versions starting at the date the caller workflow file was added.

Don't stub Windows out to satisfy the pipeline: that would ship an attested archive that only prints an error.

Rule out unsupported targets with only `cargo-swole`'s own `compile_error!`. Ship x86_64 Linux with glibc and both macOS architectures. The Linux preload requires x86_64 and glibc, and `bench` can fail on other Linux targets once its perf probe succeeds. [The Windows build](/quest/m1/windows/build.md) enables x86_64 Windows for `bench` once it lands.
