# Commits & PRs

PRs into `main` land as squash commits, so the PR title becomes the commit subject. Use conventional-commit PR titles (`feat: ...`, `fix(harness): ...`, `chore: ...`, `docs: ...`; `!` for breaking changes), since release-plz picks version bumps from them.

Keep the PR body short and structured, and list every public surface change: the `#[bench]` harness, CLI, `--report` and `metrics.json` schemas, and anything that changes a count's fingerprint.

# Landing

Pull requests run no CI, so run `just ci` locally before `quest review`. Queue the reviewed head with `quest pr land <pr> <reviewed head's full SHA>`, which runs `Queue / Check` (`just ci` on `quest-queue/main/candidate`) and squashes into `main`. When only docs changed, `just ci` checks only the quest tree; when only `site/` (or docs and `site/`) changed, it runs the quest, site, and TOML linters; `just ci-full` always checks everything. The admin bypass of `main`'s rulesets is for emergencies only.

# Website

[swole.kixel.me](https://swole.kixel.me) is `site/public`, and `just site` fills in its numbers from the raw runs in [`site/evidence`](site/evidence/README.md). Describe only released behavior there. `og.png` is a 1200 by 630 capture of the hero, so retake it when the barbell changes. After landing a change, publish it with `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` set by running `just deploy-site`.

# Releasing

On pushes to `main` touching a crate, `.github/workflows/release-pr.yml` runs `release-plz` to open or update a release PR (bumping the workspace version, the exact `swole-macros` and `swolesim` pins, and each crate's `CHANGELOG.md`) from conventional-commit titles, and `.github/workflows/release.yml` publishes `swole-macros`, `swole`, `swolesim`, and `cargo-swole` to crates.io once that PR merges through the queue.

- `just ci` runs cargo-semver-checks for a workspace version without its `swole-v<version>` tag, comparing `swole` with the latest published tag. A too-small release bump is corrected by landing a `!` PR so release-plz regenerates the release PR. If another PR reaches the queue before the release tag is pushed, retry it after the tag exists or the failed release run is repaired.
- Never push commits to a release PR's branch: release-plz closes a PR carrying one and opens a new one. Correct a changelog entry on `main` in `.release-plz.toml` instead.
- To finish a failed release, dispatch a fresh run (`gh workflow run release.yml --ref main`).
- Trusted publishing cannot create a crate, so a new crate's first version is published by hand.
- On breaking releases, update affected downstream consumers: `moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, and `moq-dev/moq.pro` (private).
