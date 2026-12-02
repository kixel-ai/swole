# [S] Attach prebuilt cargo-swole binaries to each release

## Goal

Starting with the first gated release, each `cargo-swole` release on crates.io gets attested prebuilt binaries, which crabx and cargo-binstall install, for the hosts swole measures on (x86_64 Linux with glibc for every mode, plus aarch64 Linux with glibc, macOS, and, once [the Windows build](/quest/m1/windows/build.md) lands, x86_64 Windows for `bench`). Each archive carries the license notices of swole and every dependency compiled into it. `release.yml` builds the archives before publishing to crates.io and attests those same archives afterward.

## Plan

Decided 2026-12-02 ([maintainer decision](https://github.com/kixel-ai/swole/pull/127#issuecomment-7357567246)):

- ✅ Give Crabx a source cutoff at the first gated release (rejected: a one-time backfill of `0.1.0`). The published `0.1.0` source remains available from crates.io and fails Windows builds without the skip diagnostic.
- ✅ Keep automatic release recovery (rejected: publishing only the triggering commit). Prepare and retain archives for each exact commit release-plz can publish. The release job waits for preparation and the `crabx.yml` signer verifies and attests the same bytes after crates.io records the source commit.

[Crabx `pipeline-v1.3.0`](https://github.com/kixel-ai/crabx/blob/pipeline-v1.3.0/pipeline/README.md) supplies license notices and target skips. Its dry run checks only the calling commit and discards the archives. Its publisher discovers versions from the date the caller workflow file was added and builds again.

Don't stub Windows out to satisfy the pipeline: that would ship an attested archive that only prints an error.

Rule out unsupported targets with only `cargo-swole`'s own `compile_error!`. Ship glibc Linux and macOS on x86_64 and aarch64. The Linux preload requires x86_64 and glibc. On aarch64 Linux, `test` and wall-clock `bench` run without it, `quick` requires x86_64's `rdpmc`, and `sim` requires its CPU fingerprint. [The Windows build](/quest/m1/windows/build.md) enables x86_64 Windows for `bench` once it lands.

## Waiting

- kixel-ai/crabx: a tagged pipeline supports a source cutoff and prepares archives from exact release candidates for its signer to attest after crates.io publication. Track [the reusable workflow change](https://github.com/kixel-ai/crabx/issues/140).
