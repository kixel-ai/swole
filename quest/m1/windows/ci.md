# [S] Windows job in check.yml

## Goal

`check.yml` runs the workspace's clippy and tests on a GitHub-hosted Windows runner after each push to `main`, beside its `macos` job, so Windows-only breakage that Linux's cross-clippy cannot catch, such as a broken spawn, injection, or path, surfaces within one landing. Nothing waits on it.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): cross-clippy in `just ci` gates merges, and this hosted job runs the tests, since the merge queue has no Windows host.

- A `windows` job on `windows-2025` beside `macos`, inheriting `check.yml`'s push trigger, coalescing `concurrency` group, and read-only `contents: read` permissions, and reusing its `actions/cache` restore and save steps with the same key, so it never builds cold where the cache should cover it.
- No Nix on Windows: install the toolchain `rust-toolchain.toml` pins through rustup, then run `cargo clippy --locked --workspace --all-targets -- -D warnings` and `cargo test --locked --workspace --all-targets`, as `just clippy` and `just test` do, so bench-target fixtures such as `crates/swole/benches/allocs.rs` and `bypass.rs` run too.
- Hosted Windows runners run elevated, so the [counters](/quest/m1/windows/counters.md) tests run wherever the VM exposes a PMU and skip, saying why, where it doesn't.

## Required

- [Windows build](/quest/m1/windows/build.md) - tests that build and pass on Windows
