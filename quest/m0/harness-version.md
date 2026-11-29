# [S] Refuse a harness from another swole release

## Goal

`swole` runs a benchmark target only when the `swole` harness it was built with comes from the same release as the runner, and otherwise fails before measuring anything, naming both versions and how to align them.

## Plan

Once both are on crates.io, `cargo install cargo-swole` installs the newest runner while a workspace's `Cargo.lock` keeps the harness it resolved, so the two drift apart. They speak through `SWOLE_*` environment variables and the records the harness prints, and a harness older than the runner ignores a variable it never read, measuring without what the runner asked for and reporting it as if it had.

✅ Decided 2026-11-29 (maintainer, at [kixel-ai/swole#60](https://github.com/kixel-ai/swole/pull/60)'s pick, from CodeRabbit's threads there): check both sides, since a runner already released can never refuse a newer harness (rejected: the runner-side check alone).

- The runner passes its crate version in a `SWOLE_*` variable, and the harness refuses a runner-driven invocation, one existing runners mark with `SWOLE_LIST` or `SWOLE_BENCH`, when it is missing or differs from its own. That covers a `0.1.0` runner with nothing changed in it, while plain `cargo bench` and `cargo test --benches`, which set neither, still run the harness directly.
- The harness prints its crate version in the listing the runner already takes before any run, and the runner requires it to equal its own. A harness that prints none predates the check and is refused the same way.
- Exact equality, not semver compatibility, since the protocol between them is private and changes in any release.
- Each error names both versions and both fixes: change the workspace's `swole` requirement (`cargo update -p swole` cannot move an exact pin), or `cargo install cargo-swole --version <v>`.
