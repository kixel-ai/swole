# [S] Nightly Windows tests on a GitHub-hosted runner

## Goal

A scheduled workflow runs the workspace's tests on a GitHub-hosted Windows runner each night and reports failures, so Windows-only breakage that clippy cannot catch, such as a broken spawn, injection, or path, surfaces within a day. Nothing waits on it.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): cross-clippy in `just ci` gates merges, and this nightly runs the tests, since the merge queue has no Windows host.

- A `schedule` workflow on `windows-latest` with a read-only `GITHUB_TOKEN`, installing the toolchain `rust-toolchain.toml` pins and running `cargo test --workspace`. Skip the run when `main` hasn't moved since the last green nightly.
- Restore builds from the shared mbx cache as dotfiles' `mbx/README.md` describes, if hosted runners can reach it; otherwise cache `target/` keyed on `Cargo.lock` and the toolchain, so the nightly never builds cold where a cache should cover it.
- Hosted Windows runners run elevated, so the [counters](/quest/m1/windows/counters.md) tests run wherever the VM exposes a PMU and skip, saying why, where it doesn't.
- Report a failure where the maintainer sees it: a failing scheduled run notifies the workflow's last editor by default; check that this reaches the maintainer, or open an issue on failure.

## Required

- [Windows build](/quest/m1/windows/build.md) - tests that build and pass on Windows
