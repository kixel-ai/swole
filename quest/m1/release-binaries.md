# [S] Attach prebuilt cargo-swole binaries to each release

## Goal

Each `cargo-swole` release on crates.io gets attested prebuilt binaries, which crabx and cargo-binstall install, for the hosts swole measures on (x86_64 Linux for every mode; Linux, macOS, and, once [the Windows build](/quest/m1/windows/build.md) lands, x86_64 Windows for `bench`), each archive carrying the license notices of swole and every dependency compiled into it. `release.yml` builds them on every target before it publishes to crates.io, so a version whose binaries fail to build is never published.

## Plan

Call crabx's release pipeline from `release.yml` the way crabx's own `release.yml` does: a `check` job runs `crabx-dry-run.yml`, the `release` job (release-plz) needs it, and a `binaries` job runs `crabx.yml` after `release`, pinned to the same pipeline release.

As of `pipeline-v1.0.1`, the pipeline can't do this for swole:

- It builds every binary crate on every target and holds back a crate's whole release when one target fails. `cargo-swole` doesn't compile on Windows (its library uses `std::os::unix` throughout), and on aarch64 or musl Linux it embeds an empty preload, so `sim` and `quick` fail there.
- Its archives hold only the executables, without the MIT and Apache-2.0 notices that redistributing swole and its statically linked dependencies requires.

Don't stub Windows out to satisfy the pipeline: that would ship an attested archive that only prints an error.

Recommendation, once crabx skips targets a crate rules out: on each target `cargo-swole` cannot serve, its build must fail with nothing but its own `compile_error!` naming what it needs, or crabx will not skip it. x86_64 Windows is a target swole serves for `bench` ([decided 2026-12-01](/quest/m1/windows/README.md)): until [the Windows build](/quest/m1/windows/build.md) lands, rule out every Windows target by gating the library's and binary's Unix-only code behind `cfg(unix)`, so the `compile_error!` is the only diagnostic; that quest narrows it to non-x86_64 Windows, and the release ships an x86_64 Windows archive once it lands. Rule out every target where an advertised mode cannot run, such as x86_64 musl, where `bench` fails once the perf probe succeeds. Ship a target only when every mode swole promises for that host runs there.

## Waiting

- kixel-ai/crabx: a tagged pipeline release whose archives bundle license notices, which skips a target a crate rules out with its own target-gated `compile_error!` (rather than a per-crate target list in the caller's config), and which holds `crabx-dry-run.yml`: `pipeline-v1.2.0`, which crabx's [pipeline-v1.2](https://github.com/kixel-ai/crabx/blob/main/quest/m1/pipeline-v1.2.md) quest tags once [pipeline-notices](https://github.com/kixel-ai/crabx/blob/main/quest/m1/pipeline-notices.md) and [pipeline-target-skip](https://github.com/kixel-ai/crabx/blob/main/quest/m1/pipeline-target-skip.md) land (`pipeline-v1.1.0` shipped without either); check with `git ls-remote --tags https://github.com/kixel-ai/crabx 'pipeline-v*'` and that release's `pipeline/README.md`.
