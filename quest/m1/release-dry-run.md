# [XS] Gate swole's crates.io publish on crabx's dry run

## Goal

`release.yml` builds `cargo-swole` on every target crabx's pipeline will before it publishes to crates.io, so a version whose binaries fail to build on one target (Windows, say) is never published: the pipeline then holds back that version's archives on every target.

## Plan

Call `kixel-ai/crabx/.github/workflows/crabx-dry-run.yml` from `release.yml`'s `check` job, as crabx's own `release.yml` does, make `crate` need it, and move the `binaries` job's `crabx.yml` pin to the same `pipeline-v1.1.0` commit, which also adds musl archives.

## Waiting

- kixel-ai/crabx: tag `pipeline-v1.1.0`, the first pipeline release holding `crabx-dry-run.yml`; check with `git ls-remote --tags https://github.com/kixel-ai/crabx pipeline-v1.1.0`.
