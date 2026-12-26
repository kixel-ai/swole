# [S] Semver-check releases and gate dependency policy offline

## Goal

A release PR whose `swole` library API broke without a matching version bump fails `just ci`, and so cannot land, checked by `cargo-semver-checks`, and `just check` enforces a `deny.toml` license, ban, and source policy offline, so a forgotten `!` cannot ship a breaking `swole` API change as a patch to caret-requiring consumers and a new dependency cannot bring an unvetted license or registry.

Non-goals: semver coverage of `#[bench]` attribute syntax (`swole-macros` is a proc-macro, which `cargo-semver-checks` cannot check), the CLI, or output formats, which still depend on the `!` in the PR title; provenance attestations for the `.crate` tarballs; a nightly workflow; RustSec advisory or yanked-crate checks in the merge queue.

## Plan

Decided 2026-12-26 (maintainer delegated the pick, `/quest-import` of [#478](https://github.com/kixel-ai/swole/issues/478)):

- ✅ Check `swole`'s API with `cargo-semver-checks` from `just ci`, only when the workspace version has no `swole-v<version>` tag (a release PR, which lands through the merge queue like any other), so a too-small bump is refused before it reaches `main` and `just release`'s replay of untagged release commits can never publish it; never inside `release-plz`, because the check builds rustdoc for the crate and its dependencies, running their build scripts and proc macros, and `release-plz` would do that in the `Plz` job beside the GitHub App token and `id-token: write` (`.release-plz.toml` already sets `publish_no_verify = true` for the same reason) (rejected: a post-merge `release.yml` job, where the rejected commit stays in `just release`'s replay range and a correctly marked but unreleased breaking change fails dispatches and schedules; letting `release-plz` run it, which also auto-bumps; a `just semver` recipe plus `nightly.yml` like `moq-dev/kodecs`, heavy for a five-item public API; no semver gate, since [docs/reference.md](/docs/reference.md) tells consumers to depend on `swole = "0.3"`).
- ✅ Add `deny.toml` and run `cargo deny check licenses bans sources` from `just _lint`, offline (rejected: full `cargo deny check` in `just ci`, whose advisory database fetch needs the network and fails unrelated PRs when RustSec publishes; no policy, which [audit-deps](/quest/m3/audit-deps.md) does not replace, since it runs weekly and by hand).
- ✅ Move advisories and yanked crates into [audit-deps](/quest/m3/audit-deps.md), whose Plan this PR extends with a `cargo deny check advisories` step (rejected: a pre-publish `cargo deny check advisories` in `release.yml`, an extra release-time network failure mode for an unannounced dev-dependency).
- ✅ Reject `.crate` SLSA provenance attestations (rejected: copying `kixel-ai/rind`'s ~300 lines of `CARGO`-wrapping repack scripts, since `release-plz` exposes no uploaded digests; crates.io publishing already uses OIDC trusted publishing and `binaries.yml` already attests the CLI archives through `crabx`).

Implementation guidance:

- Add `cargo-semver-checks` and `cargo-deny` to the dev shell's packages. [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md) ([#488](https://github.com/kixel-ai/swole/pull/488)) moves `flake.nix` onto `quest.lib.mkFlake` with `rust.tools = false`, which keeps `mkFlake`'s `cargo-deny` out, so add both to `shell.packages` explicitly if it has landed.
- Because `Plz` runs `nix develop --command just release`, the binary is then on `release-plz`'s `PATH`: set `semver_check = false` in `.release-plz.toml`'s `[workspace]`, with a comment naming the credential exposure, and prove `release-plz` no longer invokes it (for example `release-plz update` with `RUST_LOG=debug`).
- Add a `just` recipe that `ci` runs: read the workspace version, and when `swole-v<version>` exists, print that it skipped and exit 0; otherwise run `cargo semver-checks --package swole --baseline-rev swole-v<highest published version below it>` and fail on any change the bump does not allow. An ordinary commit, including a pending `feat!`, keeps the published version and skips. The baseline is a local tag, so the check needs no registry access: confirm the merge queue's checkout has the tags (`kixel-ai/swole/.github/workflows/queue-build.yml` and Quest's queue-run), fetching them in the recipe only if not, and fail loud when the baseline tag is missing rather than skipping. Name both causes in the failure message: a release PR whose bump is too small is fixed by raising its version on the release branch, or by landing a `!` PR so release-plz regenerates it; any other PR queued after a release PR landed but before `release-plz` pushed its tag is refused until that tag exists (or the failed release run is repaired), then passes on a retry.
- Only `swole` is checked: `swole-macros` is a proc-macro, and `cargo-swole`'s library is `#![cfg(swole_supported)]` and exports only a hidden `main`.
- `deny.toml`: allow the licenses the current 103-crate `Cargo.lock` actually uses (no blanket allow), deny unknown registries and Git sources, and deny wildcard requirements on workspace crates. Make the lint step pass offline (for example `cargo deny --offline` or `--locked` metadata), and prove it by running it with the network unavailable.

## Related

- [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md) - rewrites `flake.nix`, where the new packages go
- [audit-deps](/quest/m3/audit-deps.md) - owns advisory and yanked-crate review, added in this PR

## Closes

- [#478](https://github.com/kixel-ai/swole/issues/478)
