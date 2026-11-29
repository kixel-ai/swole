# [S] Refuse a harness from another swole release

## Goal

`swole` runs a benchmark target only when the `swole` harness it was built with comes from the same release as the runner, and otherwise fails before measuring anything, naming both versions and the `cargo update -p swole` or `cargo install cargo-swole` that aligns them.

## Plan

Once both are on crates.io, `cargo install cargo-swole` installs the newest runner while a workspace's `Cargo.lock` keeps the harness it resolved, so the two drift apart. They speak through `SWOLE_*` environment variables and the records the harness prints, and a harness older than the runner ignores a variable it never read, measuring without what the runner asked for and reporting it as if it had.

Recommendation: the harness prints its crate version in the listing the runner already takes before any run, and the runner requires it to equal its own; a harness that prints none predates the check and is refused the same way. Exact equality, not semver compatibility, since the protocol between them is private and changes in any release.
