# Commits & PRs

PRs into `main` land as squash commits, so the PR title becomes the commit subject. Use conventional-commit PR titles (`feat: ...`, `fix(harness): ...`, `chore: ...`, `docs: ...`; `!` for breaking changes), since release-plz picks version bumps from them.

Keep the PR body short and structured, and list every public surface change: the `#[bench]` harness, CLI, `--report` and `metrics.json` schemas, and anything that changes a count's fingerprint.

# Landing

Pull requests run no CI, so run `just ci` locally before `quest review`. Queue the reviewed head with `quest merge --squash --land <reviewed head's full SHA> <pr>`, which runs `Queue / Check` (`just ci` on `quest-queue/main/candidate`) and squashes into `main`. The admin bypass of `main`'s rulesets is for emergencies only.

# Releasing

`.github/workflows/release.yml` runs `release-plz` on pushes to `main` touching a crate: it opens or updates a release PR (bumping the workspace version, the exact `swole-macros` and `swolesim` pins, and each crate's `CHANGELOG.md`) from conventional-commit titles, and publishes `swole-macros`, `swole`, `swolesim`, and `cargo-swole` to crates.io once that PR merges through the queue. Trusted publishing cannot create `swolesim`, so its initial version must be published by hand once before the first release-plz publish.

- `just ci` runs cargo-semver-checks for a workspace version without its `swole-v<version>` tag, comparing `swole` with the latest published tag. A too-small release bump is corrected by landing a `!` PR so release-plz regenerates the release PR. If another PR reaches the queue before the release tag is pushed, retry it after the tag exists or the failed release run is repaired.
- Never push commits to a release PR's branch: release-plz closes a PR carrying one and opens a new one. Correct a changelog entry on `main` in `.release-plz.toml` instead.
- To finish a failed release, dispatch a fresh run (`gh workflow run release.yml --ref main`).
- Trusted publishing cannot create a crate, so a new crate's first version is published by hand.
